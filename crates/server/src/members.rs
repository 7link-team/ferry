//! The hosts of this cluster. Their node programs keep the list here and get
//! it back; only they can use these paths, by proving that they have the
//! master key. The web entry of a node does not forward the paths at all.
use crate::{
    db,
    entities::{
        cluster_info as info, cluster_nodes as nodes, cluster_tokens as tokens, workspaces,
    },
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
        Applicant, CreatedToken, INTERNAL, Identity, Issued, Join, JoinAnswer, Member, MemberRole,
        Members, NewToken, Path, Place, Refused, Register, Renew, SignedJoin, Sync, Synced,
        internal_secret,
    },
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, ExprTrait,
    QueryFilter, QueryOrder, TransactionTrait, sea_query::Expr,
};
use std::{collections::BTreeSet, sync::OnceLock, time::Duration};

/// A member that has not reported for this long is shown as away.
const ONLINE_MS: i64 = 30_000;
/// How long a host may ask again for what its token has already given it.
const RETRY_MS: i64 = 24 * 3_600_000;
/// Certificates, leases and the order of events rely on clocks this close.
const CLOCK_MS: i64 = 30_000;
/// How long a report waits for news. Shorter than a member counts as online.
const WAIT: Duration = Duration::from_secs(10);

/// In place of a host's ID: this member is not to become one.
const NO_HOST: i64 = -1;

static SECRET: OnceLock<String> = OnceLock::new();

/// Opens the paths below to the node programs of this cluster.
pub fn configure() {
    if let Ok(key) = std::env::var("FERRY_MASTER_KEY")
        && !key.trim().is_empty()
    {
        let _ = SECRET.set(internal_secret(&key));
    }
}

pub fn routes() -> Router<AppState> {
    let routes = Router::new()
        .route("/register", post(register))
        .route("/tokens", post(create_token))
        .route("/join", post(join))
        .route("/renew", post(renew))
        .route("/sync", post(sync))
        .route("/remove", post(remove));
    Router::new().nest(INTERNAL, routes)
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
async fn lock(conn: &impl ConnectionTrait) -> Result<Option<info::Model>> {
    info::Entity::update_many()
        .col_expr(
            info::Column::UpdatedBy,
            Expr::col(info::Column::UpdatedBy).into(),
        )
        .filter(info::Column::Id.eq(1))
        .exec(conn)
        .await?;
    Ok(info::Entity::find_by_id(1).one(conn).await?)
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

fn spec_aad() -> String {
    crate::vault::aad("0", "cluster-info", "1")
}
fn token_aad(node: i64) -> String {
    crate::vault::aad("0", "cluster-node", &node.to_string())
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
    let certificate = issue(s, info, &node)?;
    node.certificate = certificate.certificate;
    node.certificate_serial = certificate.serial;
    node.certificate_until = certificate.valid_until;
    nodes::Entity::insert(nodes::ActiveModel::from(node.clone()).reset_all())
        .exec(conn)
        .await?;
    changed(conn).await?;
    let first = workspaces::Entity::find()
        .order_by_asc(workspaces::Column::Id)
        .one(conn)
        .await?;
    if let Some(workspace) = first {
        if role == MemberRole::Database {
            // Installed before there was this list: it is a host already, or
            // the operator has since decided otherwise.
            let host = crate::node::host_with(conn, &applicant.host_token.0).await?;
            set_host(conn, id, host.unwrap_or(NO_HOST)).await?;
        }
        adopt(s, conn, Id::from(workspace.id)).await?;
    }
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

/// Makes every member that is no host yet one of this workspace.
pub async fn adopt(s: &AppState, conn: &impl ConnectionTrait, workspace: Id) -> Result<()> {
    let waiting = nodes::Entity::find()
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::HostId.eq(0))
        .order_by_asc(nodes::Column::Id)
        .all(conn)
        .await?;
    for node in waiting {
        let token = s.vault.open_secret(&node.host_token, &token_aad(node.id))?;
        let host = crate::node::add_host(s, conn, workspace, &token, &node.name).await?;
        set_host(conn, node.id, host).await?;
    }
    Ok(())
}

/// The first host says who it is, with every start: the first time this
/// creates the cluster's record, also for one installed before there was any.
async fn register(
    State(s): State<AppState>,
    _: NodeProgram,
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
        None => insert(&s, &tx, &info, &body.node, MemberRole::Database).await?,
    };
    tx.commit().await?;
    Ok(Json(Identity {
        id: node.id.to_string(),
        issued: issued(&node),
    }))
}

async fn create_token(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(body): Json<NewToken>,
) -> Result<Json<CreatedToken>> {
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    let (token, now) = (secret(), db::now());
    let expires_at = now + i64::from(body.minutes) * 60_000;
    tokens::Entity::insert(tokens::ActiveModel {
        id: Set(s.next_id()?.into()),
        token_hash: Set(fingerprint(&token)),
        public_key: Set(String::new()),
        node_id: Set(0),
        expires_at: Set(expires_at),
        expires_by: Set(0),
        used_at: Set(0),
        used_by: Set(0),
        created_at: Set(now),
        created_by: Set(0),
        updated_at: Set(now),
        updated_by: Set(0),
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(Json(CreatedToken {
        secret: Secret(token),
        expires_at,
    }))
}

async fn join(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(body): Json<SignedJoin>,
) -> Result<Json<JoinAnswer>> {
    Ok(Json(match decide(&s, &body, db::now()).await? {
        Ok(identity) => JoinAnswer::Accepted(identity),
        Err(refused) => {
            tracing::warn!(?refused, "a host was not taken into the cluster");
            JoinAnswer::Refused(refused)
        }
    }))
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
    if (request.clock - now).abs() > CLOCK_MS {
        return Ok(Err(Refused::Clock {
            ahead: request.clock - now,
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
        .filter(tokens::Column::TokenHash.eq(fingerprint(&request.token.0)))
        .one(&tx)
        .await?;
    let Some(token) = found else {
        return Ok(Err(Refused::UnknownToken));
    };
    if !token.public_key.is_empty() {
        if token.public_key != request.node.public_key {
            return Ok(Err(Refused::UsedToken));
        }
        if now > token.expires_at + RETRY_MS {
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
    if now > token.expires_at {
        return Ok(Err(Refused::ExpiredToken));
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
    tokens::Entity::update_many()
        .col_expr(tokens::Column::PublicKey, Expr::value(key))
        .col_expr(tokens::Column::NodeId, Expr::value(node.id))
        .col_expr(tokens::Column::UsedAt, Expr::value(now))
        .col_expr(tokens::Column::UpdatedAt, Expr::value(now))
        .filter(tokens::Column::Id.eq(token.id))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    tracing::info!(node = node.id, name = %node.name, "a host joined the cluster");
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
    Json(body): Json<Renew>,
) -> Result<Json<Issued>> {
    let id = body.id.parse::<Id>().map_err(|_| ApiError::missing())?;
    let tx = s.db.begin().await?;
    let info = known(lock(&tx).await?)?;
    let node = nodes::Entity::find_by_id(i64::from(id))
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::PublicKey.eq(&body.public_key))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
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
    tx.commit().await?;
    Ok(Json(issued))
}

async fn sync(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(body): Json<Sync>,
) -> Result<Json<Synced>> {
    let id = i64::from(body.id.parse::<Id>().map_err(|_| ApiError::missing())?);
    let paths = serde_json::to_string(&body.paths).map_err(|_| broken("paths"))?;
    let kept = nodes::Entity::update_many()
        .col_expr(nodes::Column::SeenAt, Expr::value(db::now()))
        .col_expr(nodes::Column::Paths, Expr::value(paths))
        // After an offline renewal this host knows its serial and we do not.
        .col_expr(nodes::Column::CertificateSerial, Expr::value(&body.serial))
        .filter(nodes::Column::Id.eq(id))
        .filter(nodes::Column::State.eq("active"))
        .exec(&s.db)
        .await?
        .rows_affected;
    if kept != 1 {
        return Ok(Json(Synced::Removed));
    }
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

async fn list(s: &AppState, version: i64) -> Result<Members> {
    let now = db::now();
    let (active, removed): (Vec<_>, Vec<_>) = nodes::Entity::find()
        .order_by_asc(nodes::Column::Id)
        .all(&s.db)
        .await?
        .into_iter()
        .partition(|node| node.state == "active");
    let member = |node: nodes::Model| {
        Some(Member {
            id: node.id.to_string(),
            name: node.name,
            place: serde_json::from_str(&node.place).ok()?,
            role: match node.role.as_str() {
                "database" => MemberRole::Database,
                _ => MemberRole::Server,
            },
            serial: node.certificate_serial,
            online: node.seen_at > now - ONLINE_MS,
            paths: serde_json::from_str::<Vec<Path>>(&node.paths).unwrap_or_default(),
        })
    };
    let denied = removed.into_iter().map(|node| node.certificate_serial);
    Ok(Members {
        version,
        active: active.into_iter().filter_map(member).collect(),
        denied: denied.filter(|serial| !serial.is_empty()).collect(),
    })
}

#[derive(serde::Deserialize)]
struct Remove {
    id: String,
}

async fn remove(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(body): Json<Remove>,
) -> Result<Json<serde_json::Value>> {
    let id = i64::from(body.id.parse::<Id>().map_err(|_| ApiError::missing())?);
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    let node = nodes::Entity::find_by_id(id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if node.role == "database" {
        let text = "the host with the database cannot be removed";
        return Err(ApiError(StatusCode::CONFLICT, text.into(), None));
    }
    if node.state == "active" {
        let now = db::now();
        nodes::Entity::update_many()
            .col_expr(nodes::Column::State, Expr::value("removed"))
            .col_expr(nodes::Column::RemovedAt, Expr::value(now))
            .col_expr(nodes::Column::UpdatedAt, Expr::value(now))
            .filter(nodes::Column::Id.eq(id))
            .exec(&tx)
            .await?;
        changed(&tx).await?;
    }
    tx.commit().await?;
    Ok(Json(serde_json::json!({"id": body.id})))
}

#[cfg(test)]
mod tests;
