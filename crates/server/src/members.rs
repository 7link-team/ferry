//! Membership reports prove possession of the registered machine key.
//! The web entry does not forward internal membership routes.
use crate::{
    cluster::database_route::DatabaseRoute,
    db,
    entities::{cluster_info as info, cluster_nodes as nodes, cluster_tokens as tokens},
    error::{ApiError, Json, Result},
    snowflake::Id,
    state::AppState,
    tokens::{fingerprint, secret},
};
use axum::{
    Router,
    extract::{FromRequestParts, State},
    http::{StatusCode, header, request::Parts},
    routing::post,
};
use ferry_protocol::cluster::{
    Secret,
    certificates::{self, Authority, NODE_DAYS},
    members::{
        ActivationReply, ActivationRequest, Applicant, CreatedToken, INTERNAL, Identity, Issued,
        Join, JoinAnswer, Member, MemberRole, Members, NewToken, Path, Place, Refused, Register,
        RemoveRequest, Renew, SignedCall, SignedJoin, Sync, Synced, internal_secret,
    },
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, ExprTrait,
    QueryFilter, QueryOrder, TransactionTrait, sea_query::Expr,
};
use std::{collections::BTreeSet, sync::OnceLock, time::Duration};

mod acme;
mod addresses;
mod backup;
mod domain;
pub(crate) mod health;
pub(crate) mod ownership;
mod protection;
mod replacement;
pub(crate) mod rotation;
mod system;

#[derive(Default, serde::Deserialize, serde::Serialize)]
struct MemberReport {
    paths: Vec<Path>,
    telemetry: Option<ferry_protocol::cluster::members::MachineTelemetry>,
    replicas: Option<Vec<ferry_protocol::cluster::replica::Status>>,
    backup: Option<ferry_protocol::cluster::members::BackupStatus>,
    #[serde(default)]
    failover: Option<serde_json::Value>,
    #[serde(default)]
    replica_epoch: Option<u64>,
    #[serde(default)]
    upgrade: Option<ferry_protocol::cluster::verdict::UpgradeSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mailbox: Option<String>,
}

fn machine_report(node: &nodes::Model) -> MemberReport {
    serde_json::from_str(&node.paths).unwrap_or_default()
}

/// A member that has not reported for this long is shown as away.
const ONLINE_MS: i64 = 30_000;
const JOIN_LIFETIME_MS: i64 = 3_600_000;
/// Certificates, leases and the order of events rely on clocks this close.
const CLOCK_MS: i64 = 30_000;
/// How long a report waits for news. Shorter than a member counts as online.
const WAIT: Duration = Duration::from_secs(3);

/// Setup explicitly opted in, but its administrator has yet to create a workspace.
const SHARE_AT_SETUP: i64 = -1;

static SECRET: OnceLock<String> = OnceLock::new();

/// Opens the paths below to the node programs of this cluster.
pub fn configure(key: &str) {
    let _ = SECRET.set(internal_secret(key));
}

pub fn routes() -> Router<AppState> {
    let routes = Router::new()
        .route("/register", post(register))
        .route("/tokens", post(create_token))
        .route("/join", post(join))
        .route("/renew", post(renew))
        .route("/sync", post(sync))
        .route("/backup-work", post(backup::work))
        .route(
            ferry_protocol::cluster::protection::WORK,
            post(protection::work),
        )
        .route("/clock", post(health::clock))
        .route(
            ferry_protocol::cluster::members::ADDRESSES,
            post(addresses::command),
        )
        .route("/activation", post(activation))
        .route("/remove/prepare", post(prepare_removal))
        .route(
            ferry_protocol::cluster::members::REPLACEMENT_READY,
            post(replacement::ready),
        )
        .route(ferry_protocol::cluster::domain::ENTRY, post(domain::entry))
        .route(ferry_protocol::cluster::domain::LOCAL, post(domain::local))
        .route("/remove", post(remove));
    Router::new()
        .nest(INTERNAL, routes)
        .merge(domain::routes())
        .merge(ownership::routes())
        .merge(system::routes())
        .merge(backup::routes())
        .merge(protection::routes())
}

pub struct NodeProgram;

impl FromRequestParts<AppState> for NodeProgram {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self> {
        let given = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if allowed(SECRET.get().map(String::as_str), given) {
            return Ok(Self);
        }
        Err(ApiError::missing())
    }
}

fn allowed(secret: Option<&str>, given: Option<&str>) -> bool {
    // Digests differ unpredictably, so comparing them tells nothing.
    matches!((secret, given), (Some(secret), Some(given))
        if fingerprint(secret) == fingerprint(given))
}

fn broken(what: &str) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, what.into(), None)
}

/// Serializes every change of the membership, and says which cluster it is.
pub(crate) async fn lock(
    conn: &impl ConnectionTrait,
) -> std::result::Result<Option<info::Model>, sea_orm::DbErr> {
    info::Entity::update_many()
        .col_expr(
            info::Column::UpdatedBy,
            Expr::col(info::Column::UpdatedBy).into(),
        )
        .filter(info::Column::Id.eq(1))
        .exec(conn)
        .await?;
    info::Entity::find_by_id(1).one(conn).await
}

async fn changed(conn: &impl ConnectionTrait) -> Result<()> {
    info::Entity::update_many()
        .col_expr(
            info::Column::Version,
            Expr::col(info::Column::Version).add(1),
        )
        .col_expr(info::Column::UpdatedAt, Expr::value(db::now()))
        .filter(info::Column::Id.eq(1))
        .exec(conn)
        .await?;
    Ok(())
}

fn known(info: Option<info::Model>) -> Result<info::Model> {
    info.ok_or_else(|| {
        ApiError(
            StatusCode::CONFLICT,
            "the cluster is not registered".into(),
            None,
        )
    })
}

pub(crate) fn spec_aad() -> String {
    crate::vault::aad("0", "cluster-info", "1")
}
fn token_aad(node: i64) -> String {
    crate::vault::aad("0", "cluster-node", &node.to_string())
}

pub(crate) async fn install_restored_member(
    tx: &sea_orm::DatabaseTransaction,
    restored: &crate::restore::Identity,
    id: i64,
    vault: &crate::vault::Vault,
    importing: bool,
) -> anyhow::Result<()> {
    let applicant = &restored.applicant;
    anyhow::ensure!(id > 0 && check(applicant).is_ok(), "invalid restore member");
    let now = db::now();
    let old = info::Entity::find_by_id(1).one(tx).await?;
    let exists = old.is_some();
    if !exists && !importing {
        return Err(ApiError::missing().into());
    }
    anyhow::ensure!(
        old.as_ref()
            .is_none_or(|old| old.cluster_id != restored.cluster_id),
        "restore requires a new cluster ID"
    );
    let mut cluster = old
        .map(info::ActiveModel::from)
        .unwrap_or_else(|| info::ActiveModel {
            id: Set(1),
            created_at: Set(now),
            created_by: Set(0),
            ..Default::default()
        });
    cluster.cluster_id = Set(restored.cluster_id.clone());
    cluster.ca_certificate = Set(restored.ca_certificate.clone());
    cluster.spec = Set(vault.seal(&restored.ca_key, &spec_aad())?);
    cluster.version = Set(1);
    cluster.updated_at = Set(now);
    cluster.updated_by = Set(0);
    if exists {
        cluster.update(tx).await?;
    } else {
        cluster.insert(tx).await?;
    }
    nodes::Entity::insert(
        nodes::ActiveModel::from(nodes::Model {
            id,
            name: crate::hosts::runner::reported_name(&applicant.name),
            role: "database".into(),
            state: "active".into(),
            place: serde_json::to_string(&applicant.place)?,
            domain: applicant.domain.clone().unwrap_or_default(),
            public_key: applicant.public_key.clone(),
            certificate: restored.issued.certificate.clone(),
            certificate_serial: restored.issued.serial.clone(),
            certificate_until: restored.issued.valid_until,
            host_token: vault.seal(&applicant.host_token.0, &token_aad(id))?,
            host_id: 0,
            paths: "[]".into(),
            seen_at: now,
            seen_by: 0,
            removed_at: 0,
            removed_by: 0,
            created_at: now,
            created_by: 0,
            updated_at: now,
            updated_by: 0,
        })
        .reset_all(),
    )
    .exec(tx)
    .await?;
    Ok(())
}

fn authority(s: &AppState, info: &info::Model) -> Result<Authority> {
    Ok(Authority {
        certificate: info.ca_certificate.clone(),
        key: s.vault.open_secret(&info.spec, &spec_aad())?,
    })
}

fn names(place: &Place, domain: &str) -> Vec<String> {
    let addresses = place.addresses().map(|address| address.ip().to_string());
    let domain = Some(domain.to_owned()).filter(|domain| !domain.is_empty());
    addresses.chain(domain).collect()
}

fn issue(s: &AppState, info: &info::Model, node: &nodes::Model) -> Result<Issued> {
    let place: Place = serde_json::from_str(&node.place).map_err(|_| broken("node record"))?;
    certificates::issue(
        &info.cluster_id,
        &authority(s, info)?,
        &node.public_key,
        Some(&node.id.to_string()),
        names(&place, &node.domain),
        NODE_DAYS,
    )
    .map_err(|error| broken(&format!("certificate: {error:#}")))
}

fn issued(node: &nodes::Model) -> Issued {
    Issued {
        certificate: node.certificate.clone(),
        serial: node.certificate_serial.clone(),
        valid_until: node.certificate_until,
    }
}

fn check(node: &Applicant) -> std::result::Result<(), Refused> {
    let invalid = |detail: &str| {
        Err(Refused::Invalid {
            detail: detail.into(),
        })
    };
    let addresses: Vec<_> = node.place.addresses().map(|a| a.ip()).collect();
    let usable =
        |ip: &std::net::IpAddr| !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast();
    if addresses.is_empty() || addresses.len() > 16 || !addresses.iter().all(usable) {
        return invalid("addresses");
    }
    if node.place.port == 0 || node.place.cluster_port == 0 {
        return invalid("ports");
    }
    if node.host_token.0.len() != 64 {
        return invalid("host token");
    }
    if node
        .domain
        .as_ref()
        .is_some_and(|domain| domain.len() > 253)
    {
        return invalid("domain");
    }
    Ok(())
}

/// Adds the host to the list. The caller holds the lock.
async fn insert(
    s: &AppState,
    conn: &impl ConnectionTrait,
    info: &info::Model,
    applicant: &Applicant,
    role: MemberRole,
) -> Result<nodes::Model> {
    let (id, now) = (i64::from(s.next_id()?), db::now());
    let mut node = nodes::Model {
        id,
        name: crate::hosts::runner::reported_name(&applicant.name),
        role: match role {
            MemberRole::Database => "database",
            MemberRole::Server => "server",
        }
        .into(),
        state: "active".into(),
        place: serde_json::to_string(&applicant.place).map_err(|_| broken("place"))?,
        domain: applicant.domain.clone().unwrap_or_default(),
        public_key: applicant.public_key.clone(),
        certificate: String::new(),
        certificate_serial: String::new(),
        certificate_until: 0,
        host_token: s.vault.seal(&applicant.host_token.0, &token_aad(id))?,
        host_id: 0,
        paths: "[]".into(),
        seen_at: now,
        seen_by: 0,
        removed_at: 0,
        removed_by: 0,
        created_at: now,
        created_by: 0,
        updated_at: now,
        updated_by: 0,
    };
    health::require_issuer_clock(conn).await?;
    let certificate = issue(s, info, &node)?;
    node.certificate = certificate.certificate;
    node.certificate_serial = certificate.serial;
    node.certificate_until = certificate.valid_until;
    nodes::Entity::insert(nodes::ActiveModel::from(node.clone()).reset_all())
        .exec(conn)
        .await?;
    changed(conn).await?;
    Ok(node)
}

async fn set_host(conn: &impl ConnectionTrait, node: i64, host: i64) -> Result<()> {
    nodes::Entity::update_many()
        .col_expr(nodes::Column::HostId, Expr::value(host))
        .filter(nodes::Column::Id.eq(node))
        .exec(conn)
        .await?;
    Ok(())
}

pub(crate) async fn opt_in_at_setup(conn: &impl ConnectionTrait, actor: Id) -> Result<()> {
    let node = nodes::Entity::find()
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::Role.eq("database"))
        .order_by_asc(nodes::Column::Id)
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    nodes::Entity::update_many()
        .col_expr(nodes::Column::HostId, Expr::value(SHARE_AT_SETUP))
        .col_expr(nodes::Column::UpdatedBy, Expr::value(i64::from(actor)))
        .col_expr(nodes::Column::UpdatedAt, Expr::value(db::now()))
        .filter(nodes::Column::Id.eq(node.id))
        .filter(nodes::Column::HostId.eq(0))
        .exec(conn)
        .await?;
    Ok(())
}

pub(crate) async fn share_from_setup(
    s: &AppState,
    conn: &impl ConnectionTrait,
    workspace: Id,
    actor: Id,
) -> Result<()> {
    let node = nodes::Entity::find()
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::HostId.eq(SHARE_AT_SETUP))
        .filter(nodes::Column::UpdatedBy.eq(i64::from(actor)))
        .one(conn)
        .await?;
    if let Some(node) = node {
        let host = share_with(s, conn, &node, workspace).await?;
        let user = crate::entities::users::Entity::find_by_id(i64::from(actor))
            .one(conn)
            .await?
            .ok_or_else(ApiError::missing)?;
        crate::accounts::platform::audit(
            s,
            conn,
            &crate::accounts::auth::User {
                id: actor,
                email: user.email,
                name: user.name,
                is_superadmin: user.is_superadmin != 0,
            },
            "share",
            "machines",
            node.id.into(),
            serde_json::json!({
                "workspace_id": workspace, "host_id": Id::from(host), "setup": true,
            }),
        )
        .await?;
    }
    Ok(())
}

async fn share_with(
    s: &AppState,
    conn: &impl ConnectionTrait,
    node: &nodes::Model,
    workspace: Id,
) -> Result<i64> {
    let token = s.vault.open_secret(&node.host_token, &token_aad(node.id))?;
    let host = crate::node::add_host(s, conn, workspace, &token, &node.name).await?;
    set_host(conn, node.id, host).await?;
    changed(conn).await?;
    Ok(host)
}

/// The first host says who it is, with every start: the first time this
/// creates the cluster's record, also for one installed before there was any.
async fn register(
    State(s): State<AppState>,
    operator: LocalOperator,
    Json(body): Json<Register>,
) -> Result<Json<Identity>> {
    if let Err(refused) = check(&body.node) {
        let text = format!("the host's description is not usable: {refused:?}");
        return Err(ApiError(StatusCode::BAD_REQUEST, text, None));
    }
    let tx = s.db.begin().await?;
    // First workspace creation and member insertion must see each other.
    crate::accounts::platform::lock(&tx).await?;
    let info = match lock(&tx).await? {
        Some(info) if info.cluster_id == body.cluster_id => info,
        Some(_) => {
            let text = "the database belongs to another cluster";
            return Err(ApiError(StatusCode::CONFLICT, text.into(), None));
        }
        None => {
            let now = db::now();
            let info = info::Model {
                id: 1,
                cluster_id: body.cluster_id.clone(),
                ca_certificate: body.ca.clone(),
                spec: s.vault.seal(&body.ca_key.0, &spec_aad())?,
                version: 1,
                created_at: now,
                created_by: 0,
                updated_at: now,
                updated_by: 0,
            };
            info::Entity::insert(info::ActiveModel::from(info.clone()).reset_all())
                .exec(&tx)
                .await?;
            info
        }
    };
    let node = nodes::Entity::find()
        .filter(nodes::Column::PublicKey.eq(&body.node.public_key))
        .one(&tx)
        .await?;
    let node = match node {
        Some(node) => node,
        None if active(&tx).await?.is_empty() => {
            let node = insert(&s, &tx, &info, &body.node, MemberRole::Database).await?;
            if let Some(name) = body.node.domain.as_deref() {
                domain::configure_initial(&s, &tx, name).await?;
            }
            crate::accounts::platform::audit(
                &s,
                &tx,
                &operator.0,
                "register",
                "machines",
                node.id.into(),
                serde_json::json!({"fingerprint": fingerprint(&node.public_key)}),
            )
            .await?;
            node
        }
        None => return Err(ApiError::forbidden()),
    };
    tx.commit().await?;
    Ok(Json(Identity {
        id: node.id.to_string(),
        issued: issued(&node),
    }))
}

async fn create_token(
    State(s): State<AppState>,
    operator: LocalOperator,
    Json(body): Json<NewToken>,
) -> Result<Json<CreatedToken>> {
    create_credential(&s, &operator.0, None, body.replace.as_deref()).await
}

fn database_route(s: &AppState) -> Option<&crate::cluster::database_route::DatabaseRoute> {
    s.cluster
        .as_ref()
        .and_then(|cluster| cluster.database_route())
}

fn database_primary(s: &AppState, members: &[nodes::Model]) -> Option<i64> {
    primary_member(
        database_route(s)
            .and_then(|route| route.snapshot())
            .as_ref(),
        members,
    )
}

fn primary_member(
    decision: Option<&crate::cluster::database_route::Decision>,
    members: &[nodes::Model],
) -> Option<i64> {
    if let Some(decision) =
        decision.filter(|decision| decision.protected || decision.requires_lease)
    {
        return decision.primary.as_deref()?.parse().ok();
    }
    members
        .iter()
        .find(|node| node.role == "database")
        .map(|node| node.id)
}

async fn create_credential(
    s: &AppState,
    actor: &crate::accounts::auth::User,
    admin: Option<&crate::accounts::platform::Admin>,
    replace: Option<&str>,
) -> Result<Json<CreatedToken>> {
    let tx = s.db.begin().await?;
    crate::accounts::platform::lock(&tx).await?;
    if let Some(admin) = admin {
        crate::accounts::platform::check_admin(&tx, admin).await?;
    }
    known(lock(&tx).await?)?;
    if let Some(old) = replace {
        if admin.is_some() {
            if database_route(s).is_some_and(|route| route.protected_or_unavailable()) {
                return Err(replacement::conflict(
                    "deployment.clusterReplacementInvalid",
                ));
            }
            let old_id = old.parse::<i64>().map_err(|_| ApiError::missing())?;
            let node = nodes::Entity::find_by_id(old_id)
                .one(&tx)
                .await?
                .ok_or_else(ApiError::missing)?;
            if node.state != "removed" && system::fresh(&node, db::now()) {
                return Err(replacement::conflict(
                    "deployment.clusterReplacementInvalid",
                ));
            }
        }
        replacement::available(&replacement::placement(&tx).await?, old)?;
    }
    let (token, now) = (secret(), db::now());
    let expires_at = now + JOIN_LIFETIME_MS;
    let id = s.next_id()?;
    tokens::Entity::insert(tokens::ActiveModel {
        id: Set(id.into()),
        token_hash: Set(replacement::credential_hash(&token, replace)),
        public_key: Set(String::new()),
        node_id: Set(0),
        expires_at: Set(expires_at),
        expires_by: Set(0),
        used_at: Set(0),
        used_by: Set(0),
        created_at: Set(now),
        created_by: Set(actor.id.into()),
        updated_at: Set(now),
        updated_by: Set(actor.id.into()),
    })
    .exec(&tx)
    .await?;
    crate::accounts::platform::audit(
        s,
        &tx,
        actor,
        "create-join-credential",
        "machines",
        id,
        serde_json::json!({"expires_at": expires_at, "replace": replace}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(CreatedToken {
        secret: Secret(token),
        expires_at,
        credential_id: admin.map(|_| id.to_string()),
    }))
}

async fn join(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(body): Json<SignedJoin>,
) -> Result<Json<JoinAnswer>> {
    ensure_membership_open(&s)?;
    Ok(Json(match decide(&s, &body, db::now()).await? {
        Ok(identity) => JoinAnswer::Accepted(identity),
        Err(refused) => {
            tracing::warn!(?refused, "a host was not taken into the cluster");
            crate::accounts::platform::audit(
                &s,
                &s.db,
                &machine_actor("cluster join"),
                "join-refused",
                "machines",
                0.into(),
                serde_json::json!({"reason": refused}),
            )
            .await?;
            JoinAnswer::Refused(refused)
        }
    }))
}

fn ensure_membership_open(s: &AppState) -> Result<()> {
    if s.cluster
        .as_ref()
        .and_then(|cluster| cluster.database_route())
        .is_some_and(DatabaseRoute::maintenance)
    {
        return Err(ApiError::localized(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::i18n::Message::new("server.clusterMaintenance"),
        ));
    }
    Ok(())
}

/// Binds the token to the key and lists the host, both or neither. The key
/// that has a token gets the same answer again, any other key gets nothing.
async fn decide(
    s: &AppState,
    signed: &SignedJoin,
    now: i64,
) -> Result<std::result::Result<Identity, Refused>> {
    let Ok(request) = serde_json::from_str::<Join>(&signed.request.0) else {
        return Ok(Err(Refused::Invalid {
            detail: "request".into(),
        }));
    };
    let message = SignedJoin::message(&signed.nonce, &signed.request.0);
    if !certificates::verify(&request.node.public_key, &message, &signed.signature) {
        return Ok(Err(Refused::BadSignature));
    }
    if request.clock.abs_diff(now) > CLOCK_MS as u64 {
        return Ok(Err(Refused::Clock {
            ahead: request.clock.saturating_sub(now),
        }));
    }
    if let Err(refused) = check(&request.node) {
        return Ok(Err(refused));
    }
    let tx = s.db.begin().await?;
    // Keep the same lock order as registration and workspace creation.
    crate::accounts::platform::lock(&tx).await?;
    let info = known(lock(&tx).await?)?;
    let found = tokens::Entity::find()
        .filter(tokens::Column::TokenHash.eq(replacement::credential_hash(
            &request.token.0,
            request.replace.as_deref(),
        )))
        .one(&tx)
        .await?;
    let Some(token) = found else {
        return Ok(Err(if request.replace.is_some() {
            Refused::ReplacementUnavailable
        } else {
            Refused::UnknownToken
        }));
    };
    if !token.public_key.is_empty() {
        if token.public_key != request.node.public_key {
            return Ok(Err(Refused::UsedToken));
        }
        if now >= token.expires_at {
            return Ok(Err(Refused::ExpiredToken));
        }
        let node = nodes::Entity::find_by_id(token.node_id).one(&tx).await?;
        return Ok(match node.filter(|node| node.state == "active") {
            Some(node) => Ok(Identity {
                id: node.id.to_string(),
                issued: issued(&node),
            }),
            None => Err(Refused::Removed),
        });
    }
    if now >= token.expires_at {
        return Ok(Err(Refused::ExpiredToken));
    }
    if let Some(old) = request.replace.as_deref()
        && replacement::available(&replacement::placement(&tx).await?, old).is_err()
    {
        return Ok(Err(Refused::ReplacementUnavailable));
    }
    let taken: BTreeSet<_> = active(&tx)
        .await?
        .iter()
        .filter_map(|node| serde_json::from_str::<Place>(&node.place).ok())
        .flat_map(|place| place.addresses().collect::<Vec<_>>())
        .collect();
    if let Some(address) = request.node.place.addresses().find(|a| taken.contains(a)) {
        return Ok(Err(Refused::AddressTaken {
            address: address.to_string(),
        }));
    }
    let key = &request.node.public_key;
    let used = nodes::Entity::find()
        .filter(nodes::Column::PublicKey.eq(key))
        .one(&tx)
        .await?;
    if used.is_some() {
        return Ok(Err(Refused::Invalid {
            detail: "the key belongs to another member".into(),
        }));
    }
    let node = insert(s, &tx, &info, &request.node, MemberRole::Server).await?;
    replacement::joined(&tx, node.id, request.replace.clone(), now).await?;
    tokens::Entity::update_many()
        .col_expr(tokens::Column::PublicKey, Expr::value(key))
        .col_expr(tokens::Column::NodeId, Expr::value(node.id))
        .col_expr(tokens::Column::UsedAt, Expr::value(now))
        .col_expr(tokens::Column::UpdatedAt, Expr::value(now))
        .filter(tokens::Column::Id.eq(token.id))
        .exec(&tx)
        .await?;
    crate::accounts::platform::audit(
        s,
        &tx,
        &machine_actor(&node.name),
        "join",
        "machines",
        node.id.into(),
        serde_json::json!({"fingerprint": fingerprint(&node.public_key), "replace": request.replace}),
    )
    .await?;
    tx.commit().await?;
    tracing::info!(node = node.id, name = %node.name, "a host joined the cluster");
    let (notification, name, key) = (s.clone(), node.name.clone(), fingerprint(&node.public_key));
    tokio::spawn(async move {
        if let Err(error) = ownership::notify_join(&notification, &name, &key).await {
            tracing::warn!(status = %error.0, "machine join notification failed");
        }
    });
    Ok(Ok(Identity {
        id: node.id.to_string(),
        issued: issued(&node),
    }))
}

pub(crate) async fn active(conn: &impl ConnectionTrait) -> Result<Vec<nodes::Model>> {
    Ok(nodes::Entity::find()
        .filter(nodes::Column::State.eq("active"))
        .order_by_asc(nodes::Column::Id)
        .all(conn)
        .await?)
}

async fn renew(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<Issued>> {
    let tx = s.db.begin().await?;
    let info = known(lock(&tx).await?)?;
    let node = authenticate_call(&tx, "/renew", &proof).await?;
    let _: Renew = serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    health::require_clock(&tx, &node.id.to_string()).await?;
    health::require_issuer_clock(&tx).await?;
    let issued = issue(&s, &info, &node)?;
    nodes::Entity::update_many()
        .col_expr(nodes::Column::Certificate, Expr::value(&issued.certificate))
        .col_expr(
            nodes::Column::CertificateSerial,
            Expr::value(&issued.serial),
        )
        .col_expr(
            nodes::Column::CertificateUntil,
            Expr::value(issued.valid_until),
        )
        .col_expr(nodes::Column::UpdatedAt, Expr::value(db::now()))
        .filter(nodes::Column::Id.eq(node.id))
        .exec(&tx)
        .await?;
    changed(&tx).await?;
    crate::accounts::platform::audit(
        &s,
        &tx,
        &machine_actor(&node.name),
        "renew",
        "machines",
        node.id.into(),
        serde_json::json!({"serial": issued.serial}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(issued))
}

async fn sync(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<Synced>> {
    let node = authenticate_call(&s.db, "/sync", &proof).await?;
    if node.state != "active" {
        return Ok(Json(Synced::Removed));
    }
    let body: Sync = serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let id = node.id;
    let tx = s.db.begin().await?;
    let Some(node) = lock_report(&tx, id).await? else {
        return Ok(Json(Synced::Removed));
    };
    let mut report = machine_report(&node);
    report.paths = body.paths.clone();
    report.telemetry = body.telemetry.clone();
    report.replicas = body.replicas.clone();
    report.backup = body.backup.clone();
    report.failover = body.failover.clone();
    report.replica_epoch = body.replica_epoch;
    report.upgrade = body.upgrade.clone();
    save_report(&tx, id, &report, Some(db::now())).await?;
    if let Some(clock) = body.clock {
        let offset = body
            .clock_offset_ms
            .unwrap_or_else(|| clock.saturating_sub(proof.sent_at));
        health::save(&tx, id, offset, &body.disks).await?;
    }
    tx.commit().await?;
    addresses::acknowledge(&s, id, &body).await?;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let version = known(info::Entity::find_by_id(1).one(&s.db).await?)?.version;
        let now = tokio::time::Instant::now();
        // A server that is about to stop does not keep anybody waiting.
        if version != body.version || now >= deadline || !s.scheduler.claiming() {
            return Ok(Json(Synced::Members(list(&s, version).await?)));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn lock_report(tx: &sea_orm::DatabaseTransaction, id: i64) -> Result<Option<nodes::Model>> {
    use sea_orm::sea_query::Expr;
    nodes::Entity::update_many()
        .col_expr(nodes::Column::Paths, Expr::col(nodes::Column::Paths).into())
        .filter(nodes::Column::Id.eq(id))
        .filter(nodes::Column::State.eq("active"))
        .exec(tx)
        .await?;
    Ok(nodes::Entity::find_by_id(id)
        .filter(nodes::Column::State.eq("active"))
        .one(tx)
        .await?)
}

async fn save_report(
    tx: &sea_orm::DatabaseTransaction,
    id: i64,
    report: &MemberReport,
    seen: Option<i64>,
) -> Result<()> {
    let report = serde_json::to_string(report).map_err(|_| broken("member report"))?;
    let mut update = nodes::Entity::update_many()
        .col_expr(nodes::Column::Paths, Expr::value(report))
        .filter(nodes::Column::Id.eq(id));
    if let Some(seen) = seen {
        update = update.col_expr(nodes::Column::SeenAt, Expr::value(seen));
    }
    update.exec(tx).await?;
    Ok(())
}

async fn authenticate_call(
    conn: &impl ConnectionTrait,
    path: &str,
    proof: &SignedCall,
) -> Result<nodes::Model> {
    if db::now().abs_diff(proof.sent_at) > CLOCK_MS as u64 {
        return Err(ApiError::missing());
    }
    let id = proof.id.parse::<Id>().map_err(|_| ApiError::missing())?;
    let node = nodes::Entity::find_by_id(i64::from(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if !certificates::verify(&node.public_key, &proof.message(path), &proof.signature)
        || (node.state != "active" && path != "/sync")
    {
        return Err(ApiError::missing());
    }
    Ok(node)
}

async fn list(s: &AppState, version: i64) -> Result<Members> {
    let now = db::now();
    let health = health::all(&s.db).await?;
    let (active, removed): (Vec<_>, Vec<_>) = nodes::Entity::find()
        .order_by_asc(nodes::Column::Id)
        .all(&s.db)
        .await?
        .into_iter()
        .partition(|node| node.state == "active");
    let member = |node: nodes::Model| {
        let paths = machine_report(&node).paths;
        Some(Member {
            id: node.id.to_string(),
            name: node.name,
            domain: Some(node.domain).filter(|domain| !domain.is_empty()),
            place: serde_json::from_str(&node.place).ok()?,
            role: match node.role.as_str() {
                "database" => MemberRole::Database,
                _ => MemberRole::Server,
            },
            serial: node.certificate_serial,
            public_key: node.public_key,
            host_id: (node.host_id > 0).then(|| node.host_id.to_string()),
            online: node.seen_at > now - ONLINE_MS,
            paths,
            health: health
                .get(&node.id.to_string())
                .cloned()
                .unwrap_or_default(),
        })
    };
    Ok(Members {
        version,
        replicas: replacement::placement(&s.db).await?,
        active: active.into_iter().filter_map(member).collect(),
        denied: removed
            .iter()
            .map(|node| &node.certificate_serial)
            .filter(|serial| !serial.is_empty())
            .cloned()
            .collect(),
        removed: removed
            .into_iter()
            .map(|node| (node.id.to_string(), node.public_key))
            .collect(),
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FileActivation {
    #[default]
    Waiting,
    Granted,
    Working,
    Refused(String),
}

impl FileActivation {
    pub(crate) fn working(&self) -> bool {
        matches!(self, Self::Working)
    }

    fn allowed(&self) -> bool {
        matches!(self, Self::Granted | Self::Working)
    }

    pub(crate) fn reason(&self) -> Option<&str> {
        match self {
            Self::Waiting => Some("waiting_for_activation"),
            Self::Refused(reason) => Some(reason),
            _ => None,
        }
    }
}

fn activation_key(id: i64) -> String {
    format!("files.activation.{id}")
}

async fn activation_record(
    conn: &impl ConnectionTrait,
    id: i64,
) -> Result<Option<crate::entities::cluster_leases::Model>> {
    use crate::entities::cluster_leases as records;
    Ok(records::Entity::find_by_id(activation_key(id))
        .filter(records::Column::Member.eq(""))
        .one(conn)
        .await?)
}

pub(crate) async fn file_activation(
    conn: &impl ConnectionTrait,
    id: i64,
) -> Result<FileActivation> {
    match activation_record(conn, id).await? {
        Some(row) => serde_json::from_str(&row.value)
            .map_err(|_| broken("invalid cluster activation record")),
        None => Ok(FileActivation::Waiting),
    }
}

async fn save_activation(
    tx: &sea_orm::DatabaseTransaction,
    id: i64,
    state: &FileActivation,
) -> Result<()> {
    use crate::entities::cluster_leases as records;
    let name = activation_key(id);
    let value =
        serde_json::to_string(state).map_err(|_| broken("invalid cluster activation state"))?;
    let now = db::now();
    if let Some(row) = activation_record(tx, id).await? {
        let changed = records::Entity::update_many()
            .col_expr(records::Column::Value, Expr::value(value))
            .col_expr(
                records::Column::Revision,
                Expr::col(records::Column::Revision).add(1),
            )
            .col_expr(records::Column::UpdatedAt, Expr::value(now))
            .filter(records::Column::Name.eq(name))
            .filter(records::Column::Revision.eq(row.revision))
            .exec(tx)
            .await?;
        if changed.rows_affected != 1 {
            return Err(broken("cluster activation record changed"));
        }
    } else {
        records::Entity::insert(records::ActiveModel {
            name: Set(name),
            value: Set(value),
            revision: Set(1),
            fence: Set(String::new()),
            member: Set(String::new()),
            expires_at: Set(i64::MAX),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        })
        .exec(tx)
        .await?;
    }
    Ok(())
}

pub(crate) fn database_host(route: Option<&DatabaseRoute>, member: i64, role: &str) -> bool {
    match route {
        None => role == "database",
        Some(route) => route.decision().is_some_and(|decision| {
            if decision.protected {
                decision.primary.as_deref().and_then(|id| id.parse().ok()) == Some(member)
            } else {
                role == "database"
            }
        }),
    }
}

fn file_activation_exempt(route: Option<&DatabaseRoute>, member: i64, role: &str) -> bool {
    // The bootstrap member was admitted with the initial file store. Its file
    // service must keep serving durable copies after another member takes over SQL.
    role == "database" || database_host(route, member, role)
}

pub(crate) async fn require_file_activation(
    conn: &impl ConnectionTrait,
    member: &str,
    route: Option<&DatabaseRoute>,
) -> Result<()> {
    let id = member.parse::<i64>().map_err(|_| ApiError::missing())?;
    let row = nodes::Entity::find_by_id(id)
        .filter(nodes::Column::State.eq("active"))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if file_activation_exempt(route, id, &row.role) || file_activation(conn, id).await?.allowed() {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::CONFLICT,
            "cluster file activation has not been granted".into(),
            None,
        ))
    }
}

async fn activation_wait(
    db: &impl ConnectionTrait,
    files: &crate::artifact_store::cluster::ClusterStore,
    id: i64,
    route: Option<&DatabaseRoute>,
) -> Result<Option<&'static str>> {
    let platform = crate::entities::platform_state::Entity::find_by_id(1)
        .one(db)
        .await?;
    if platform.is_none_or(|row| row.initialized == 0) {
        return Ok(Some("platform_not_initialized"));
    }
    if !files.import_complete() {
        return Ok(Some("catalogue_import_pending"));
    }
    for host in active(db)
        .await?
        .into_iter()
        .filter(|host| host.id != id && !file_activation_exempt(route, host.id, &host.role))
    {
        let state = file_activation(db, host.id).await?;
        if matches!(state, FileActivation::Granted) || host.id < id && !state.working() {
            return Ok(Some("waiting_for_previous_member"));
        }
    }
    if files
        .missing(db)
        .await
        .map_err(|error| broken(&error.to_string()))?
        != 0
    {
        return Ok(Some("file_copies_missing"));
    }
    Ok(None)
}

async fn activation(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<ActivationReply>> {
    let id = authenticate_call(&s.db, "/activation", &proof).await?.id;
    let body: ActivationRequest =
        serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let files = s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.stored_files());
    let Some(files) = files else {
        return Ok(Json(ActivationReply {
            allowed: false,
            reason: Some("file_service_unavailable".into()),
            files: None,
        }));
    };
    let member = nodes::Entity::find_by_id(id)
        .filter(nodes::Column::State.eq("active"))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let current = file_activation(&s.db, id).await?;
    let route = s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.database_route());
    // Asked every few seconds by every host; only a change needs the lock.
    if file_activation_exempt(route, id, &member.role)
        || current.working() && body.ready != Some(false)
        || current.allowed() && body.ready.is_none()
    {
        return Ok(Json(ActivationReply {
            allowed: true,
            reason: None,
            files: files.status().await.ok(),
        }));
    }
    let mut wait = None;
    let mut probed = false;
    if body.ready.is_none() && !current.allowed() {
        wait = activation_wait(&s.db, files, id, route).await?;
        if wait.is_none() {
            let probe = tokio::time::timeout(Duration::from_secs(8), files.probe(id)).await;
            probed = matches!(probe, Ok(Ok(())));
            if !probed {
                tracing::warn!(member = id, ?probe, "cluster file activation probe failed");
                wait = Some("file_probe_failed");
            }
        }
    }
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    // It may have been removed meanwhile.
    nodes::Entity::find_by_id(id)
        .filter(nodes::Column::State.eq("active"))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let current = file_activation(&tx, id).await?;
    let state = match body.ready {
        Some(true) if current.allowed() => FileActivation::Working,
        Some(false) if current.allowed() => {
            FileActivation::Refused("server_readiness_failed".into())
        }
        None if current.allowed() => current.clone(),
        None if probed => match activation_wait(&tx, files, id, route).await? {
            Some(reason) => FileActivation::Refused(reason.into()),
            None => FileActivation::Granted,
        },
        Some(_) | None => wait.map_or(current.clone(), |reason| {
            FileActivation::Refused(reason.into())
        }),
    };
    if state != current {
        save_activation(&tx, id, &state).await?;
    }
    tx.commit().await?;
    Ok(Json(ActivationReply {
        allowed: state.allowed(),
        reason: state.reason().map(str::to_owned),
        files: files.status().await.ok(),
    }))
}

async fn remove(
    State(s): State<AppState>,
    operator: LocalOperator,
    Json(body): Json<RemoveRequest>,
) -> Result<Json<serde_json::Value>> {
    remove_machine(&s, body, &operator.0, None, None, false).await
}

async fn prepare_removal(
    State(s): State<AppState>,
    operator: LocalOperator,
    Json(body): Json<RemoveRequest>,
) -> Result<Json<serde_json::Value>> {
    remove_machine(&s, body, &operator.0, None, None, true).await
}

#[derive(serde::Deserialize)]
struct PlatformRemoval {
    confirm_lost: Option<u64>,
    confirm_name: Option<String>,
}

async fn remove_platform(
    State(s): State<AppState>,
    _: system::SystemAdmin,
    proof: crate::accounts::reauth::Reauthenticated,
    crate::error::Path(id): crate::error::Path<Id>,
    Json(body): Json<PlatformRemoval>,
) -> Result<Json<serde_json::Value>> {
    proof.require(crate::accounts::reauth::Operation::RemoveMachine, Some(id))?;
    remove_machine(
        &s,
        RemoveRequest {
            id: id.to_string(),
            confirm_lost: body.confirm_lost,
        },
        &proof.admin.0.user,
        Some(&proof.admin),
        body.confirm_name.as_deref(),
        false,
    )
    .await
}

async fn remove_machine(
    s: &AppState,
    body: RemoveRequest,
    actor: &crate::accounts::auth::User,
    admin: Option<&crate::accounts::platform::Admin>,
    confirm_name: Option<&str>,
    prepare_only: bool,
) -> Result<Json<serde_json::Value>> {
    ensure_membership_open(s)?;
    let id = i64::from(body.id.parse::<Id>().map_err(|_| ApiError::missing())?);
    if body.confirm_lost.is_none()
        && let Some(files) = s
            .cluster
            .as_ref()
            .and_then(|cluster| cluster.stored_files())
        && crate::artifact_store::cluster::ClusterStore::removal_impact(&s.db, id)
            .await
            .map_err(|error| broken(&error.to_string()))?
            .0
            != 0
    {
        let _ = tokio::time::timeout(Duration::from_secs(8), files.drain(id)).await;
    }
    let tx = s.db.begin().await?;
    crate::accounts::platform::lock(&tx).await?;
    if let Some(admin) = admin {
        crate::accounts::platform::check_admin(&tx, admin).await?;
    }
    known(lock(&tx).await?)?;
    let node = nodes::Entity::find_by_id(id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let route = s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.database_route());
    if database_host(route, id, &node.role) {
        let text = "the host with the database cannot be removed";
        return Err(ApiError(StatusCode::CONFLICT, text.into(), None));
    }
    let protected = match route {
        None => false,
        Some(route) => {
            let authorized = route.decision().filter(|decision| {
                if decision.protected {
                    prepare_only || decision.retired.as_deref() == Some(body.id.as_str())
                } else {
                    node.role != "database"
                }
            });
            authorized
                .ok_or_else(|| {
                    ApiError::localized(
                        StatusCode::CONFLICT,
                        crate::i18n::Message::new("deployment.clusterRaftRemovalRequired"),
                    )
                })?
                .protected
        }
    };
    let mut previews = Vec::new();
    if node.state == "active" {
        if admin.is_some()
            && body.confirm_lost.is_some()
            && confirm_name != Some(node.name.as_str())
        {
            return Err(ApiError::forbidden());
        }
        if body.confirm_lost.is_some()
            && s.cluster
                .as_ref()
                .and_then(|cluster| cluster.stored_files())
                .is_some_and(|files| files.member_connected(id))
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "The member is connected. Remove it after its files are copied elsewhere.".into(),
                None,
            ));
        }
        let (short, lost) = crate::artifact_store::cluster::ClusterStore::removal_impact(&tx, id)
            .await
            .map_err(|error| broken(&error.to_string()))?;
        match body.confirm_lost {
            Some(count) if count == lost && (!protected || short == 0) => {}
            Some(_) | None if short != 0 || lost != 0 || body.confirm_lost.is_some() => {
                if protected {
                    return Err(ApiError::localized(
                        StatusCode::CONFLICT,
                        crate::i18n::Message::new("deployment.clusterRemovalFilesPending"),
                    ));
                }
                return Err(ApiError(
                    StatusCode::CONFLICT,
                    format!(
                        "{short} files need more copies elsewhere and {lost} would be lost. Retry after repair, or explicitly confirm losing {lost} files if the member cannot return."
                    ),
                    None,
                ));
            }
            _ => {}
        }
        if prepare_only {
            tx.rollback().await?;
            return Ok(Json(serde_json::json!({"id": body.id})));
        }
        let now = db::now();
        replacement::removing(&tx, id).await?;
        nodes::Entity::update_many()
            .col_expr(nodes::Column::State, Expr::value("removed"))
            .col_expr(nodes::Column::RemovedAt, Expr::value(now))
            .col_expr(nodes::Column::RemovedBy, Expr::value(i64::from(actor.id)))
            .col_expr(nodes::Column::UpdatedAt, Expr::value(now))
            .col_expr(nodes::Column::UpdatedBy, Expr::value(i64::from(actor.id)))
            .filter(nodes::Column::Id.eq(id))
            .exec(&tx)
            .await?;
        previews = ownership::revoke_host(s, &tx, &node).await?;
        use crate::entities::file_copies;
        file_copies::Entity::delete_many()
            .filter(file_copies::Column::NodeId.eq(id))
            .exec(&tx)
            .await?;
        crate::accounts::platform::audit(
            s,
            &tx,
            actor,
            "remove",
            "machines",
            id.into(),
            serde_json::json!({"name": node.name, "confirmed_files_lost": body.confirm_lost}),
        )
        .await?;
    }
    tx.commit().await?;
    crate::holes::close_all(&previews);
    Ok(Json(serde_json::json!({"id": body.id})))
}

fn machine_actor(name: &str) -> crate::accounts::auth::User {
    crate::accounts::auth::User {
        id: 0.into(),
        email: String::new(),
        name: name.into(),
        is_superadmin: false,
    }
}

struct LocalOperator(crate::accounts::auth::User);

impl FromRequestParts<AppState> for LocalOperator {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self> {
        NodeProgram::from_request_parts(parts, s).await?;
        let token = parts
            .headers
            .get("x-ferry-local-operator")
            .and_then(|value| value.to_str().ok());
        if !allowed(crate::node::operator_token(), token) {
            return Err(ApiError::missing());
        }
        let name = crate::node::host_name().unwrap_or("local");
        Ok(Self(machine_actor(&format!("{name} (local root)"))))
    }
}

#[cfg(test)]
mod tests;
