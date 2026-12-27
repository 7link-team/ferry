use crate::{
    client_updates::Version,
    db,
    entities::sessions::{self, Column as C},
    error::Result,
    state::AppState,
};
use axum::http::HeaderMap;
use data_encoding::BASE64URL_NOPAD;
use sea_orm::{
    ColumnTrait, Condition, DbBackend, EntityTrait, QueryFilter, Set, UpdateMany,
    sea_query::{Expr, ExprTrait},
};
use serde::de::{Error, MapAccess, Visitor};
use std::collections::HashMap;

use crate::snowflake::Id;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub(super) struct Client {
    kind: String,
    version: Option<String>,
    build: Option<String>,
    #[serde(flatten)]
    info: Info,
    changed_at: i64,
    changed_by: Id,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Info {
    source: String,
    os: Option<String>,
    os_version: Option<String>,
    device: Option<String>,
    arch: Option<String>,
    language: Option<String>,
}

pub(super) fn valid_kind(value: &str) -> bool {
    matches!(value, "web" | "desktop" | "android" | "ios")
}

fn clean(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

struct Fields;
impl<'de> Visitor<'de> for Fields {
    type Value = HashMap<String, String>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("client fields")
    }
    fn visit_map<M: MapAccess<'de>>(
        self,
        mut map: M,
    ) -> std::result::Result<Self::Value, M::Error> {
        let mut values = HashMap::new();
        while let Some((key, value)) = map.next_entry::<String, String>()? {
            if values.len() == 8
                || !clean(&key)
                || !clean(&value)
                || values.insert(key, value).is_some()
            {
                return Err(M::Error::custom("invalid client field"));
            }
        }
        Ok(values)
    }
}

impl Info {
    fn valid(&self, kind: &str, build: Option<&str>) -> bool {
        valid_kind(kind)
            && build.is_none_or(|b| {
                !b.is_empty()
                    && b.len() <= 64
                    && b.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            && [(&self.os, 24), (&self.os_version, 32), (&self.device, 80)]
                .into_iter()
                .all(|(s, max)| {
                    s.as_deref()
                        .is_none_or(|s| clean(s) && s.chars().count() <= max)
                })
            && self
                .arch
                .as_deref()
                .is_none_or(|s| s == "any" || (kind != "web" && matches!(s, "x86_64" | "aarch64")))
            && self
                .language
                .as_deref()
                .is_none_or(|s| crate::i18n::Locale::ALL.iter().any(|l| l.tag() == s))
    }
}

pub(super) fn view(row: &sessions::Model) -> Option<Client> {
    let kind = row.client_kind.as_deref()?;
    let raw = row.client_info.as_deref().filter(|s| s.len() <= 1024)?;
    let info: Info = serde_json::from_str(raw).ok()?;
    if !info.valid(kind, row.client_build.as_deref()) {
        return None;
    }
    match info.source.as_str() {
        "ua" if row.client_version.is_none() && row.client_build.is_none() => {}
        "reported" => {
            let version = row.client_version.as_deref()?;
            if Version::parse(version)?.to_string() != version {
                return None;
            }
        }
        _ => return None,
    }
    Some(Client {
        kind: kind.to_owned(),
        version: row.client_version.clone(),
        build: row.client_build.clone(),
        info,
        changed_at: row.client_changed_at,
        changed_by: row.client_changed_by.into(),
    })
}

pub(crate) struct Snapshot {
    kind: String,
    version: Option<String>,
    build: Option<String>,
    info: String,
}

impl Snapshot {
    pub(crate) fn reported(headers: &HeaderMap) -> Option<Self> {
        use serde::Deserializer;
        let mut values = headers.get_all("x-client-info").iter();
        let encoded = values.next()?.as_bytes();
        if values.next().is_some() || encoded.len() > 1024 {
            return None;
        }
        let bytes = BASE64URL_NOPAD.decode(encoded).ok()?;
        let mut de = serde_json::Deserializer::from_slice(&bytes);
        let mut fields = (&mut de).deserialize_map(Fields).ok()?;
        de.end().ok()?;
        let kind = fields.remove("kind")?;
        let version = Version::parse(fields.get("version")?)?.to_string();
        let build = fields.remove("build");
        let info = Info {
            source: "reported".into(),
            os: fields.remove("os"),
            os_version: fields.remove("os_version"),
            device: fields.remove("device"),
            arch: fields.remove("arch").map(|a| match a.as_str() {
                "arm64" | "arm64-v8a" => "aarch64".into(),
                _ => a,
            }),
            language: fields.remove("language"),
        };
        if !info.valid(&kind, build.as_deref()) {
            return None;
        }
        let info = serde_json::to_string(&info).ok()?;
        (info.len() <= 1024).then_some(Self {
            kind,
            version: Some(version),
            build,
            info,
        })
    }

    fn inferred(ua: &str) -> Option<Self> {
        let kind = if ua
            .split_ascii_whitespace()
            .any(|s| s.starts_with("Tauri/") || s.starts_with("tauri/"))
        {
            if ua.contains("Android") {
                "android"
            } else if ["iPhone", "iPad", "iPod"].iter().any(|s| ua.contains(*s)) {
                "ios"
            } else {
                "desktop"
            }
        } else if [
            "Chrome/", "CriOS/", "Safari/", "Firefox/", "FxiOS/", "Edg/", "OPR/",
        ]
        .iter()
        .any(|s| ua.contains(*s))
        {
            "web"
        } else {
            return None;
        };
        Some(Self {
            kind: kind.into(),
            version: None,
            build: None,
            info: serde_json::to_string(&Info {
                source: "ua".into(),
                ..Default::default()
            })
            .ok()?,
        })
    }

    pub(crate) fn initial(
        headers: &HeaderMap,
        agent: &str,
        now: i64,
        actor: i64,
    ) -> sessions::ActiveModel {
        let mut model = sessions::ActiveModel::default();
        if let Some(data) = Self::reported(headers).or_else(|| Self::inferred(agent)) {
            model.client_kind = Set(Some(data.kind));
            model.client_version = Set(data.version);
            model.client_build = Set(data.build);
            model.client_info = Set(Some(data.info));
            model.client_changed_at = Set(now);
            model.client_changed_by = Set(actor);
        }
        model
    }

    // SQL compares the current row, even when refresh began on an older snapshot.
    // MySQL evaluates assignments left to right: audit first, discriminator last.
    pub(crate) fn merge(
        self,
        mut update: UpdateMany<sessions::Entity>,
        backend: DbBackend,
        now: i64,
        actor: i64,
    ) -> UpdateMany<sessions::Entity> {
        let fields = [
            (C::ClientVersion, self.version),
            (C::ClientBuild, self.build),
            (C::ClientInfo, Some(self.info)),
            (C::ClientKind, Some(self.kind.clone())),
        ];
        let mut different = Condition::any();
        for (column, value) in &fields {
            let Some(value) = value else {
                different = different.add(column.is_not_null());
                continue;
            };
            let old = if backend == DbBackend::MySql {
                Expr::col(*column).cast_as(sea_orm::sea_query::Alias::new("BINARY"))
            } else {
                Expr::col(*column)
            };
            different = different.add(column.is_null()).add(old.ne(value.clone()));
        }
        let mut allowed = Condition::all();
        if self.kind == "web" {
            allowed = allowed.add(
                Condition::any()
                    .add(C::ClientKind.is_null())
                    .add(C::ClientKind.eq("web")),
            );
        }
        let changed = allowed.clone().add(different);
        let at = Expr::case(C::ClientChangedAt.lt(now), now)
            .finally(Expr::col(C::ClientChangedAt).add(1_i64));
        update = update
            .col_expr(
                C::ClientChangedAt,
                Expr::case(changed.clone(), at)
                    .finally(Expr::col(C::ClientChangedAt))
                    .into(),
            )
            .col_expr(
                C::ClientChangedBy,
                Expr::case(changed, actor)
                    .finally(Expr::col(C::ClientChangedBy))
                    .into(),
            );
        for (column, value) in fields {
            let value = Expr::value(value);
            let expr = if self.kind == "web" {
                Expr::case(allowed.clone(), value)
                    .finally(Expr::col(column))
                    .into()
            } else {
                value
            };
            update = update.col_expr(column, expr);
        }
        update
    }

    pub(crate) async fn restore(
        self,
        s: &AppState,
        actor: i64,
        id: i64,
        hash: String,
        interval: i64,
    ) -> Result<()> {
        let identity = Condition::all()
            .add(C::Id.eq(id))
            .add(C::UserId.eq(actor))
            .add(C::TokenHash.eq(hash));
        let Some(row) = sessions::Entity::find()
            .filter(identity.clone())
            .filter(C::ExpiresAt.gt(db::now()))
            .one(&s.db)
            .await?
        else {
            return Ok(());
        };
        let now = db::now();
        if (row.client_changed_at != 0 && row.client_changed_at > now - interval)
            || (self.kind == "web" && row.client_kind.as_deref().is_some_and(|k| k != "web"))
            || (row.client_kind.as_ref() == Some(&self.kind)
                && row.client_version == self.version
                && row.client_build == self.build
                && row.client_info.as_ref() == Some(&self.info))
        {
            return Ok(());
        }
        sessions::Entity::update_many()
            .col_expr(C::ClientKind, Expr::value(self.kind))
            .col_expr(C::ClientVersion, Expr::value(self.version))
            .col_expr(C::ClientBuild, Expr::value(self.build))
            .col_expr(C::ClientInfo, Expr::value(self.info))
            .col_expr(C::ClientChangedAt, Expr::value(now))
            .col_expr(C::ClientChangedBy, Expr::value(actor))
            .filter(identity)
            .filter(C::ExpiresAt.gt(now))
            .filter(C::ClientChangedAt.eq(row.client_changed_at))
            .filter(
                Condition::any()
                    .add(C::ClientChangedAt.eq(0))
                    .add(C::ClientChangedAt.lte(now - interval)),
            )
            .exec(&s.db)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(body: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-client-info",
            BASE64URL_NOPAD.encode(body.as_bytes()).parse().unwrap(),
        );
        headers
    }

    #[test]
    fn one_flat_bounded_header_only() {
        let body = r#"{"kind":"android","version":"v1.0.0-beta","arch":"arm64-v8a","device":"<text>","extra":"ignored"}"#;
        let mut headers = encoded(body);
        let report = Snapshot::reported(&headers).unwrap();
        assert_eq!(report.version.as_deref(), Some("1.0.0-beta"));
        assert!(report.info.contains("aarch64"));
        assert!(!report.info.contains("ignored"));
        headers.append("x-client-info", "AA".parse().unwrap());
        assert!(Snapshot::reported(&headers).is_none());
        let full = format!("{body:768}");
        assert_eq!(encoded(&full)["x-client-info"].as_bytes().len(), 1024);
        assert!(Snapshot::reported(&encoded(&full)).is_some());
        let mut long = HeaderMap::new();
        long.insert("x-client-info", "A".repeat(1025).parse().unwrap());
        assert!(Snapshot::reported(&long).is_none());
        for field in [
            r#""kind":"ios""#,
            r#""unknown":{}"#,
            r#""device":null"#,
            r#""os":"""#,
            r#""os":"\u202e""#,
            r#""x":"\n""#,
            r#""arch":"arm""#,
            r#""language":"en""#,
            r#""build":"a+b""#,
            r#""a":"1","b":"2","c":"3","d":"4","e":"5","f":"6","g":"7""#,
        ] {
            assert!(
                Snapshot::reported(&encoded(&format!(
                    r#"{{"kind":"web","version":"1.0.0",{field}}}"#
                )))
                .is_none(),
                "{field}"
            );
        }
        for ua in ["Android", "iPhone", "Dart/3.0"] {
            assert!(Snapshot::inferred(ua).is_none());
        }
        assert_eq!(
            Snapshot::inferred("Android Chrome/131.0").unwrap().kind,
            "web"
        );
        assert_eq!(
            Snapshot::inferred("Android Chrome/131.0 Tauri/2.0")
                .unwrap()
                .kind,
            "android"
        );
    }
}
