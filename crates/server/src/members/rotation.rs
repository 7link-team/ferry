use super::{active, info, lock, nodes, spec_aad, token_aad, tokens};
use crate::{
    db,
    entities::{credentials, hosts, repository_connections, runner_tokens, user_otp, variables},
    state::AppState,
    tokens::fingerprint,
    vault::aad,
};
use anyhow::{Context, ensure};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, TransactionTrait,
};
use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct Rotation {
    rotation_id: String,
    cluster_id: String,
    member_id: String,
    previous_ca: String,
    ca_certificate: String,
    ca_key: String,
    public_key: String,
    certificate: String,
    certificate_serial: String,
    certificate_until: i64,
    host_token: String,
    runner_key: String,
    old_runner_key: Option<String>,
}

pub(crate) async fn apply(s: &AppState, next: Rotation) -> anyhow::Result<i64> {
    let tx = s.db.begin().await?;
    let settings = crate::accounts::platform::lock(&tx).await?;
    let current = lock(&tx).await?.context("cluster is not registered")?;
    let members = active(&tx).await?;
    let [member] = members.as_slice() else {
        anyhow::bail!("Secret rotation for multiple machines is planned for a later version.");
    };
    ensure!(
        current.cluster_id == next.cluster_id
            && member.id.to_string() == next.member_id
            && member.role == "database",
        "rotation does not match the database machine"
    );
    let runner_hash = fingerprint(&next.runner_key);
    let old_runner_hash = next.old_runner_key.as_deref().map(fingerprint);
    ensure!(
        old_runner_hash.as_ref() != Some(&runner_hash),
        "rotation would retain the previous Runner key"
    );
    let host = if member.host_id > 0 {
        Some(
            hosts::Entity::find_by_id(member.host_id)
                .one(&tx)
                .await?
                .context("shared machine host is missing")?,
        )
    } else {
        None
    };
    if current.ca_certificate == next.ca_certificate {
        ensure!(
            member.certificate == next.certificate
                && member.public_key == next.public_key
                && host
                    .as_ref()
                    .is_none_or(|host| host.runner_key_hash == runner_hash),
            "a different cluster identity is already installed"
        );
        return Ok(member.host_id.max(0));
    }
    ensure!(
        current.ca_certificate == next.previous_ca,
        "cluster CA changed"
    );
    ensure!(
        host.as_ref()
            .is_none_or(|host| host.runner_key_hash != runner_hash),
        "rotation would retain the previous Runner key"
    );

    let now = db::now();
    let mut cluster: info::ActiveModel = current.into();
    cluster.ca_certificate = Set(next.ca_certificate);
    cluster.spec = Set(s.vault.seal(&next.ca_key, &spec_aad())?);
    cluster.updated_at = Set(now);
    cluster.updated_by = Set(0);
    cluster.update(&tx).await?;

    let mut node: nodes::ActiveModel = member.clone().into();
    node.public_key = Set(next.public_key);
    node.certificate = Set(next.certificate);
    node.certificate_serial = Set(next.certificate_serial);
    node.certificate_until = Set(next.certificate_until);
    node.host_token = Set(s.vault.seal(&next.host_token, &token_aad(member.id))?);
    node.updated_at = Set(now);
    node.updated_by = Set(0);
    node.update(&tx).await?;
    tokens::Entity::delete_many().exec(&tx).await?;
    if let Some(host) = host {
        runner_tokens::Entity::delete_many()
            .filter(runner_tokens::Column::HostId.eq(host.id))
            .exec(&tx)
            .await?;
        let mut update: hosts::ActiveModel = host.into();
        update.runner_key_hash = Set(runner_hash);
        update.enroll_token = Set(String::new());
        update.update(&tx).await?;
    }
    if let Some(old_hash) = old_runner_hash {
        ensure!(
            hosts::Entity::find_by_id(member.host_id)
                .filter(hosts::Column::RunnerKeyHash.eq(old_hash))
                .one(&tx)
                .await?
                .is_none(),
            "the previous Runner key still authenticates"
        );
    }
    let reseal = |value: Option<&str>, binding: &str| {
        value
            .map(|value| {
                let plain = s.vault.open_secret(value, binding)?;
                s.vault.seal(&plain, binding)
            })
            .transpose()
    };
    let update = crate::entities::platform_state::ActiveModel {
        id: Set(settings.id),
        file_storage: Set(reseal(
            settings.file_storage.as_deref(),
            crate::artifact_store::FILE_STORAGE_AAD,
        )?),
        login_security: Set(reseal(
            settings.login_security.as_deref(),
            crate::accounts::login_guard::AAD,
        )?),
        mail_config: Set(reseal(
            settings.mail_config.as_deref(),
            crate::accounts::mail::AAD,
        )?),
        geoip_config: Set(reseal(settings.geoip_config.as_deref(), crate::geoip::AAD)?),
        repository_oauth: Set(reseal(
            settings.repository_oauth.as_deref(),
            crate::repositories::auth::SETTINGS_AAD,
        )?),
        ..Default::default()
    };
    update.update(&tx).await?;
    for row in credentials::Entity::find().all(&tx).await? {
        if row.secret.is_empty() {
            continue;
        }
        let binding = aad(
            &row.workspace_id.to_string(),
            "credentials",
            &row.id.to_string(),
        );
        let value = s.vault.open_secret(&row.secret, &binding)?;
        let mut update: credentials::ActiveModel = row.into();
        update.secret = Set(s.vault.seal(&value, &binding)?);
        update.update(&tx).await?;
    }
    for row in variables::Entity::find().all(&tx).await? {
        let binding = aad(
            &row.workspace_id.to_string(),
            "variables",
            &row.id.to_string(),
        );
        let value = s.vault.open_secret(&row.value, &binding)?;
        let mut update: variables::ActiveModel = row.into();
        update.value = Set(s.vault.seal(&value, &binding)?);
        update.update(&tx).await?;
    }
    for row in user_otp::Entity::find().all(&tx).await? {
        let binding = crate::accounts::otp::aad(row.user_id);
        let value = s.vault.open_secret(&row.payload, &binding)?;
        let mut update: user_otp::ActiveModel = row.into();
        update.payload = Set(s.vault.seal(&value, &binding)?);
        update.update(&tx).await?;
    }
    for row in repository_connections::Entity::find()
        .filter(repository_connections::Column::RefreshSecret.ne(""))
        .all(&tx)
        .await?
    {
        let binding =
            crate::repositories::auth::connection_aad(row.workspace_id.into(), row.id.into());
        let value = s.vault.open_secret(&row.refresh_secret, &binding)?;
        let mut update: repository_connections::ActiveModel = row.into();
        update.refresh_secret = Set(s.vault.seal(&value, &binding)?);
        update.update(&tx).await?;
    }
    super::domain::reseal(s, &tx).await?;
    super::changed(&tx).await?;
    crate::accounts::platform::audit(
        s,
        &tx,
        &super::machine_actor(&format!("{} (local root)", member.name)),
        "rotate-secrets",
        "machines",
        member.id.into(),
        serde_json::json!({"rotation_id": next.rotation_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(member.host_id.max(0))
}
