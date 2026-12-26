//! Only the switch projection is safe to return. Secrets never implement Debug.
use crate::{
    error::{ApiError, Result},
    i18n::Message,
    state::AppState,
    vault,
};
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_is_strict() {
        for raw in [
            r#"{"enabled":null}"#,
            r#"{"enabled":false,"enabled":true}"#,
            r#"{"apns":{"paused":false}}"#,
            r#"{"fcm":{"configured":true}}"#,
            r#"{"unifiedpush":{"key":"x"}}"#,
        ] {
            assert!(serde_json::from_str::<Patch>(raw).is_err());
        }
        assert!(serde_json::from_str::<Patch>(r#"{"fcm":{"enabled":false,"clear":true}}"#).is_ok());
    }
    #[test]
    fn closed_projection() {
        let c = Config::default();
        assert_eq!(c.providers(), Vec::<&str>::new());
        assert_eq!(
            c.view(),
            json!({"enabled":false,"fcm":{"enabled":false,"configured":false,"paused":false},"apns":{"enabled":false,"configured":false,"paused":false},"unifiedpush":{"enabled":false}})
        );
        assert!(!valid_bundle("app..bundle"));
        assert!(!valid_bundle("org.test_app"));
        assert!(valid_bundle("org.example.test-app"));
    }
}

pub(crate) fn invalid() -> ApiError {
    ApiError::localized(StatusCode::BAD_REQUEST, Message::new("push.invalid"))
}
pub(crate) fn conflict() -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new("push.conflict"))
}
pub(crate) fn unavailable() -> ApiError {
    ApiError::localized(
        StatusCode::SERVICE_UNAVAILABLE,
        Message::new("push.unavailable"),
    )
}
pub(crate) fn database(_: sea_orm::DbErr) -> ApiError {
    ApiError::localized(
        StatusCode::INTERNAL_SERVER_ERROR,
        Message::new("error.database"),
    )
}

pub(crate) fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pub enabled: bool,
    pub fcm: Channel,
    pub apns: Channel,
    unifiedpush: UnifiedPush,
}
#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct UnifiedPush {
    enabled: bool,
    epoch: i64,
}
#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Channel {
    pub enabled: bool,
    pub epoch: i64,
    pub paused: bool,
    pub sealed: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fcm {
    pub project_id: String,
    pub client_email: String,
    pub private_key: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apns {
    pub key: String,
    pub team_id: String,
    pub key_id: String,
    pub bundle_id: String,
    pub environment: String,
}
impl Config {
    pub(crate) fn channel(&self, p: &str) -> Option<&Channel> {
        match p {
            "fcm" => Some(&self.fcm),
            "apns" => Some(&self.apns),
            _ => None,
        }
    }
    pub(crate) fn available(&self, p: &str) -> Option<i64> {
        let c = self.channel(p)?;
        (self.enabled && c.enabled && !c.paused && c.epoch > 0 && c.sealed.is_some())
            .then_some(c.epoch)
    }
    pub(crate) fn providers(&self) -> Vec<&'static str> {
        ["fcm", "apns"]
            .into_iter()
            .filter(|p| self.available(p).is_some())
            .collect()
    }
    pub(crate) fn view(&self) -> Value {
        let view = |c: &Channel| json!({"enabled":c.enabled,"paused":c.paused,"configured":c.sealed.is_some()});
        json!({"enabled":self.enabled,"fcm":view(&self.fcm),"apns":view(&self.apns),"unifiedpush":{"enabled":false}})
    }
    pub(crate) fn read(s: &AppState, raw: Option<&str>) -> Self {
        raw.and_then(|r| Self::decode(s, r)).unwrap_or_default()
    }
    pub(crate) fn fcm_credentials(&self, s: &AppState) -> Option<Fcm> {
        open(s, "fcm", &self.fcm)
    }
    pub(crate) fn apns_credentials(&self, s: &AppState) -> Option<Apns> {
        open(s, "apns", &self.apns)
    }
}
pub(crate) fn device_aad(workspace: i64, id: i64) -> String {
    vault::aad(&workspace.to_string(), "push_devices", &id.to_string())
}
fn aad(provider: &str) -> String {
    vault::aad("platform", provider, "1")
}
fn open<T: serde::de::DeserializeOwned>(s: &AppState, p: &str, c: &Channel) -> Option<T> {
    let text = s.vault.open_secret(c.sealed.as_deref()?, &aad(p)).ok()?;
    serde_json::from_str(&text).ok()
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Patch {
    #[serde(default, deserialize_with = "present")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    fcm: Option<FcmPatch>,
    #[serde(default, deserialize_with = "present")]
    apns: Option<ApnsPatch>,
    #[serde(default, deserialize_with = "present")]
    unifiedpush: Option<Switch>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Switch {
    #[serde(default, deserialize_with = "present")]
    enabled: Option<bool>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FcmPatch {
    #[serde(default, deserialize_with = "present")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    clear: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    service_account_json: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApnsPatch {
    #[serde(default, deserialize_with = "present")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    clear: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    key: Option<String>,
    #[serde(default, deserialize_with = "present")]
    team_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    key_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    bundle_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    environment: Option<String>,
}
fn valid_bundle(v: &str) -> bool {
    v.contains('.')
        && v.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
fn private_key(raw: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let body = raw
        .trim()
        .strip_prefix("-----BEGIN PRIVATE KEY-----")?
        .strip_suffix("-----END PRIVATE KEY-----")?;
    base64::engine::general_purpose::STANDARD
        .decode(body.split_ascii_whitespace().collect::<String>())
        .ok()
}
impl Fcm {
    fn valid(&self) -> bool {
        let id = self.project_id.as_bytes();
        (6..=30).contains(&id.len())
            && id[0].is_ascii_lowercase()
            && !id.ends_with(b"-")
            && id
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
            && self.client_email.parse::<lettre::Address>().is_ok()
            && private_key(&self.private_key)
                .is_some_and(|der| ring::signature::RsaKeyPair::from_pkcs8(&der).is_ok())
    }
    fn parse(raw: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Account {
            r#type: String,
            project_id: String,
            client_email: String,
            private_key: String,
            #[serde(default, deserialize_with = "present")]
            token_uri: Option<String>,
        }
        if !raw.trim_start().starts_with('{') {
            return Err(invalid());
        }
        let a: Account = serde_json::from_str(raw).map_err(|_| invalid())?;
        if a.r#type != "service_account"
            || a.token_uri
                .is_some_and(|u| u != "https://oauth2.googleapis.com/token")
        {
            return Err(invalid());
        }
        let c = Self {
            project_id: a.project_id,
            client_email: a.client_email,
            private_key: a.private_key,
        };
        c.valid().then_some(c).ok_or_else(invalid)
    }
}
impl Apns {
    fn valid(&self) -> bool {
        let code = |v: &str| {
            v.len() == 10
                && v.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        code(&self.key_id)
            && code(&self.team_id)
            && valid_bundle(&self.bundle_id)
            && matches!(self.environment.as_str(), "production" | "sandbox")
            && private_key(&self.key).is_some_and(|der| {
                ring::signature::EcdsaKeyPair::from_pkcs8(
                    &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
                    &der,
                    &ring::rand::SystemRandom::new(),
                )
                .is_ok()
            })
    }
}

impl Config {
    fn decode(s: &AppState, raw: &str) -> Option<Self> {
        if raw.len() > 65535 {
            return None;
        }
        let c: Self = serde_json::from_str(raw).ok()?;
        if c.unifiedpush.enabled
            || c.unifiedpush.epoch <= 0
            || [&c.fcm, &c.apns]
                .iter()
                .any(|x| x.epoch <= 0 || x.enabled && x.sealed.is_none())
            || c.fcm.sealed.is_some() && !c.fcm_credentials(s)?.valid()
            || c.apns.sealed.is_some() && !c.apns_credentials(s)?.valid()
        {
            return None;
        }
        Some(c)
    }
}
fn seal(s: &AppState, p: &str, c: &impl Serialize) -> Result<String> {
    s.vault
        .seal(&serde_json::to_string(c).map_err(|_| invalid())?, &aad(p))
}

pub(crate) async fn update(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    old: Option<&str>,
    patch: Patch,
    actor: i64,
) -> Result<(String, Value)> {
    let prior = old.and_then(|v| Config::decode(s, v));
    let damaged = old.is_some() && prior.is_none();
    let mut cfg = prior.unwrap_or_default();
    let closing = cfg.enabled && patch.enabled == Some(false);
    let opening = !cfg.enabled && patch.enabled == Some(true);
    cfg.enabled = patch.enabled.unwrap_or(cfg.enabled);
    if patch.unifiedpush.and_then(|u| u.enabled) == Some(true) {
        return Err(invalid());
    }
    let f = patch.fcm.unwrap_or_default();
    let a = patch.apns.unwrap_or_default();
    let fcm = f
        .service_account_json
        .as_deref()
        .map(Fcm::parse)
        .transpose()?;
    let apns = if [&a.key, &a.key_id, &a.team_id, &a.bundle_id, &a.environment]
        .iter()
        .any(|x| x.is_some())
    {
        let cred = Apns {
            key: a.key.ok_or_else(invalid)?,
            key_id: a.key_id.ok_or_else(invalid)?,
            team_id: a.team_id.ok_or_else(invalid)?,
            bundle_id: a.bundle_id.ok_or_else(invalid)?,
            environment: a.environment.ok_or_else(invalid)?,
        };
        if !cred.valid() {
            return Err(invalid());
        }
        Some(cred)
    } else {
        None
    };
    let f_changed = fcm.as_ref().is_some_and(|n| {
        cfg.fcm_credentials(s)
            .is_some_and(|o| o.project_id != n.project_id)
    });
    let a_changed = apns.as_ref().is_some_and(|n| {
        cfg.apns_credentials(s).is_some_and(|o| {
            o.team_id != n.team_id || o.bundle_id != n.bundle_id || o.environment != n.environment
        })
    });
    let mut audit = json!({});
    if let Some(v) = patch.enabled {
        audit["enabled"] = json!(v)
    }
    let mut revoke = Vec::new();
    let mut cancel = Vec::new();
    for (p, c, enabled, clear, replacement, changed) in [
        (
            "fcm",
            &mut cfg.fcm,
            f.enabled,
            f.clear,
            fcm.as_ref().map(|v| seal(s, "fcm", v)).transpose()?,
            f_changed,
        ),
        (
            "apns",
            &mut cfg.apns,
            a.enabled,
            a.clear,
            apns.as_ref().map(|v| seal(s, "apns", v)).transpose()?,
            a_changed,
        ),
    ] {
        let clear = clear.unwrap_or(false);
        if clear && (enabled != Some(false) || replacement.is_some()) {
            return Err(invalid());
        }
        let disabled = c.enabled && enabled == Some(false);
        c.enabled = enabled.unwrap_or(c.enabled);
        if enabled.is_some() || clear || replacement.is_some() || damaged {
            audit[p] = json!({"enabled":c.enabled,"operation":if clear{"clear"}else if replacement.is_some(){"replace"}else if damaged{"reset"}else{"switch"}});
        }
        if clear {
            c.sealed = None
        }
        if let Some(blob) = replacement {
            c.sealed = Some(blob);
            c.paused = false
        }
        if c.enabled && c.sealed.is_none() {
            return Err(invalid());
        }
        if clear || changed || damaged {
            revoke.push(p)
        }
        if clear || changed || damaged || closing || disabled || c.epoch == 0 {
            c.epoch = s.next_id()?.into();
            cancel.push(p);
        }
    }
    if damaged || closing || cfg.unifiedpush.epoch == 0 {
        cfg.unifiedpush.epoch = s.next_id()?.into();
        cancel.push("unifiedpush");
        if damaged {
            revoke.push("unifiedpush");
        }
    }
    if opening && cfg.providers().is_empty() {
        return Err(invalid());
    }
    let raw = serde_json::to_string(&cfg).map_err(|_| invalid())?;
    if raw.len() > 65535 {
        return Err(invalid());
    }
    super::devices::change_channels(s, tx, &revoke, &cancel, actor).await?;
    Ok((raw, audit))
}

#[tokio::test]
async fn disabled_and_invalid_configuration_cannot_advertise_a_provider() {
    use sea_orm::TransactionTrait;
    let (_dir, s) = crate::agents::tests::setup().await;
    let tx = s.db.begin().await.unwrap();
    for raw in [None, Some(""), Some("{}"), Some("not-json")] {
        let cfg = Config::read(&s, raw);
        assert!(cfg.providers().is_empty());
        assert!(cfg.available("other").is_none());
    }
    for value in [
        json!({"enabled":true}),
        json!({"unifiedpush":{"enabled":true}}),
        json!({"fcm":{"enabled":true}}),
        json!({"apns":{"key_id":"ABCDEFGHIJ"}}),
        json!({"apns":{"enabled":true,"clear":true}}),
    ] {
        let patch = serde_json::from_value(value).unwrap();
        assert_eq!(
            update(&s, &tx, None, patch, 1).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }
    let (raw, _) = update(&s, &tx, Some("broken"), Patch::default(), 1)
        .await
        .unwrap();
    let first = Config::read(&s, Some(&raw));
    assert!(first.fcm.epoch > 0 && first.apns.epoch > 0 && first.unifiedpush.epoch > 0);
    assert_ne!(first.fcm.epoch, first.apns.epoch);
    let patch = serde_json::from_value(json!({"apns":{"enabled":false,"clear":true}})).unwrap();
    let (next, _) = update(&s, &tx, Some(&raw), patch, 1).await.unwrap();
    let second = Config::read(&s, Some(&next));
    assert_eq!(second.fcm.epoch, first.fcm.epoch);
    assert_ne!(second.apns.epoch, first.apns.epoch);
    tx.rollback().await.unwrap();
}
