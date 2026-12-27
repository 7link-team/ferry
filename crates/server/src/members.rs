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
        ActivationReply, ActivationRequest, Applicant, CreatedToken, INTERNAL, Identity, Issued,
        Join, JoinAnswer, Member, MemberRole, Members, NewToken, Path, Place, Refused, Register,
        RemoveRequest, Renew, SignedJoin, Sync, Synced, internal_secret,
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
        .route("/activation", post(activation))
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
) -> anyhow::Result<()> {
    let applicant = &restored.applicant;
    anyhow::ensure!(id > 0 && check(applicant).is_ok(), "invalid restore member");
    let now = db::now();
    let old = info::Entity::find_by_id(1)
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    anyhow::ensure!(
        old.cluster_id != restored.cluster_id,
        "restore requires a new cluster ID"
    );
    let mut cluster: info::ActiveModel = old.into();
    cluster.cluster_id = Set(restored.cluster_id.clone());
    cluster.ca_certificate = Set(restored.ca_certificate.clone());
    cluster.spec = Set(vault.seal(&restored.ca_key, &spec_aad())?);
    cluster.version = Set(1);
    cluster.updated_at = Set(now);
    cluster.updated_by = Set(0);
    cluster.update(tx).await?;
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

pub(crate) async fn require_file_activation(
    conn: &impl ConnectionTrait,
    member: &str,
) -> Result<()> {
    let id = member.parse::<i64>().map_err(|_| ApiError::missing())?;
    let row = nodes::Entity::find_by_id(id)
        .filter(nodes::Column::State.eq("active"))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if row.role == "database" || file_activation(conn, id).await?.allowed() {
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
        .filter(|host| host.id != id && host.role != "database")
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
    Json(body): Json<ActivationRequest>,
) -> Result<Json<ActivationReply>> {
    let id = body.id.parse::<i64>().map_err(|_| ApiError::missing())?;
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
    // Asked every few seconds by every host; only a change needs the lock.
    if member.role == "database"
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
        wait = activation_wait(&s.db, files, id).await?;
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
        None if probed => match activation_wait(&tx, files, id).await? {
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
    _: NodeProgram,
    Json(body): Json<RemoveRequest>,
) -> Result<Json<serde_json::Value>> {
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
            Some(count) if count == lost => {}
            Some(_) | None if short != 0 || lost != 0 || body.confirm_lost.is_some() => {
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
        let now = db::now();
        nodes::Entity::update_many()
            .col_expr(nodes::Column::State, Expr::value("removed"))
            .col_expr(nodes::Column::RemovedAt, Expr::value(now))
            .col_expr(nodes::Column::UpdatedAt, Expr::value(now))
            .filter(nodes::Column::Id.eq(id))
            .exec(&tx)
            .await?;
        changed(&tx).await?;
        use crate::entities::file_copies;
        file_copies::Entity::delete_many()
            .filter(file_copies::Column::NodeId.eq(id))
            .exec(&tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(serde_json::json!({"id": body.id})))
}

#[cfg(test)]
mod tests;
