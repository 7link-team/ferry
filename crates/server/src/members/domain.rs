//! Cluster-wide certificate lifecycle. The membership row serializes changes
//! to this record with changes to the set of entries expected to acknowledge.
use super::{
    LocalOperator, NodeProgram, acme, authenticate_call, broken, known, lock, system::SystemAdmin,
};
use crate::{
    accounts::{
        auth::User,
        platform,
        reauth::{Operation, Reauthenticated},
    },
    db,
    entities::{cluster_info, cluster_leases as records},
    error::{ApiError, Json, Result},
    state::AppState,
};
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    routing::get,
};
use ferry_protocol::cluster::{
    Secret, certificates,
    domain::{
        self, Certificate, Challenge, EntryReply, EntryReport, Failure, Phase, Request, Status,
    },
    members::{Place, SignedCall},
};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, IntoActiveModel,
    QuerySelect, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

const KEY: &str = "domain.certificate";
const NO_STORE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];
const LEASE_MS: i64 = 90_000;
const ATTEMPT_MS: i64 = 15 * 60_000;
const STAGE_MS: i64 = 10 * 60_000;
const ACK_MS: i64 = 30_000;
const RETRY_MS: i64 = 60 * 60_000;
const RENEW_MAX_MS: i64 = 30 * 24 * 60 * 60_000;
const ORDER_LIMIT: Duration = Duration::from_secs(10 * 60);
const CLOCK_LIMIT_MS: u64 = 30_000;
type Entries = BTreeMap<i64, (Place, String)>;

pub(super) struct Grant {
    pub generation: u64,
    pub domain: String,
    pub account_key: Secret,
}

pub(super) enum OrderChange {
    Open {
        order_url: String,
    },
    Challenge(Challenge),
    CheckChallenge,
    CheckLease,
    Stage {
        certificate: String,
        private_key: Secret,
    },
    Failed(Failure),
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
struct Lifecycle {
    // Monotonic across changes of request, failures and expired order leases.
    generation: u64,
    domain: Option<String>,
    acme: bool,
    account_key: Option<Secret>,
    active: Option<Certificate>,
    active_confirmed: BTreeMap<i64, i64>,
    work: Work,
    next_attempt: i64,
    error: Option<Failure>,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
enum Work {
    #[default]
    Idle,
    Issuing(Order),
    Staging(Staged),
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Order {
    holder: i64,
    lease_until: i64,
    deadline: i64,
    entries: Entries,
    url: Option<String>,
    challenge: Option<Challenge>,
    confirmed: BTreeMap<i64, i64>,
    challenge_checked: bool,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Staged {
    certificate: Certificate,
    deadline: i64,
    entries: Entries,
    confirmed: BTreeMap<i64, i64>,
    #[serde(default)]
    activating: bool,
    #[serde(default)]
    uploaded: bool,
}

impl Lifecycle {
    fn next_generation(&mut self) -> Result<u64> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| broken("domain certificate generation overflow"))?;
        Ok(self.generation)
    }

    fn fail(&mut self, error: Failure, retry_at: i64) {
        self.work = Work::Idle;
        self.next_attempt = retry_at;
        self.error = Some(error);
    }

    fn advance(&mut self, now: i64, entries: &Entries) {
        self.active_confirmed
            .retain(|id, _| entries.contains_key(id));
        match &mut self.work {
            Work::Issuing(order) if &order.entries != entries => {
                self.fail(Failure::EntriesUnavailable, now);
            }
            Work::Issuing(order) if order.lease_until <= now || order.deadline <= now => {
                let retry_at = if order.deadline <= now {
                    now + RETRY_MS
                } else {
                    now
                };
                self.fail(Failure::LeaseExpired, retry_at);
            }
            Work::Staging(staged)
                if staged.deadline <= now || staged.certificate.valid_until <= now =>
            {
                self.fail(Failure::StagingExpired, now + RETRY_MS);
            }
            Work::Staging(staged) if staged.activating && &staged.entries != entries => {
                self.fail(Failure::EntriesUnavailable, now + RETRY_MS);
            }
            Work::Staging(staged) if &staged.entries != entries => {
                staged.confirmed.retain(|id, _| {
                    staged.entries.get(id) == entries.get(id) && entries.contains_key(id)
                });
                staged.entries = entries.clone();
            }
            _ => {}
        }
    }

    fn begin(&mut self, holder: i64, entries: Entries, now: i64) -> Result<Option<Grant>> {
        if !self.acme
            || !entries.contains_key(&holder)
            || !matches!(self.work, Work::Idle)
            || self.next_attempt > now
        {
            return Ok(None);
        }
        let Some(domain) = self.domain.clone() else {
            return Ok(None);
        };
        let generation = self.next_generation()?;
        let account_key = match &self.account_key {
            Some(key) => key.clone(),
            None => Secret(
                certificates::create_key()
                    .map_err(|_| broken("cannot create the ACME account key"))?,
            ),
        };
        self.account_key = Some(account_key.clone());
        self.work = Work::Issuing(Order {
            holder,
            lease_until: now + LEASE_MS,
            deadline: now + ATTEMPT_MS,
            entries,
            url: None,
            challenge: None,
            confirmed: BTreeMap::new(),
            challenge_checked: false,
        });
        Ok(Some(Grant {
            generation,
            domain,
            account_key,
        }))
    }

    fn stage(&mut self, certificate: Certificate, now: i64, entries: Entries, uploaded: bool) {
        self.work = Work::Staging(Staged {
            certificate,
            deadline: now + STAGE_MS,
            entries,
            confirmed: BTreeMap::new(),
            activating: false,
            uploaded,
        });
    }

    fn report(&mut self, id: i64, body: &EntryReport, seen_at: i64, now: i64) {
        if body.active.is_some() && body.active == self.active.as_ref().map(|item| item.generation)
        {
            self.active_confirmed.insert(id, seen_at);
        } else {
            self.active_confirmed.remove(&id);
        }
        match &mut self.work {
            Work::Issuing(order) => {
                if body.challenge.is_some() && body.challenge == order.challenge {
                    order.confirmed.insert(id, seen_at);
                } else {
                    order.confirmed.remove(&id);
                }
            }
            Work::Staging(staged) => {
                let generation = if staged.activating {
                    body.active
                } else {
                    body.staged
                };
                if generation == Some(staged.certificate.generation) {
                    staged.confirmed.insert(id, seen_at);
                } else {
                    staged.confirmed.remove(&id);
                }
                if !staged.entries.is_empty()
                    && staged
                        .entries
                        .keys()
                        .all(|id| recently_seen(&staged.confirmed, id, now))
                {
                    if !staged.activating {
                        staged.activating = true;
                        staged.confirmed.clear();
                        staged.deadline = now + STAGE_MS;
                        return;
                    }
                    let certificate = staged.certificate.clone();
                    if staged.uploaded {
                        self.domain = Some(certificate.domain.clone());
                        self.acme = false;
                    }
                    // Renew a third of the observed lifetime early, up to 30 days,
                    // including when the issuer supplies a short-lived certificate.
                    let window = ((certificate.valid_until - now) / 3).clamp(1, RENEW_MAX_MS);
                    self.next_attempt = certificate.valid_until - window;
                    self.active = Some(certificate);
                    self.active_confirmed = std::mem::take(&mut staged.confirmed);
                    self.error = None;
                    self.work = Work::Idle;
                }
            }
            Work::Idle => {}
        }
    }

    fn status(&self, entries: usize, now: i64) -> Status {
        let (phase, confirmed) = match &self.work {
            Work::Issuing(order) => (
                Phase::Issuing,
                order
                    .confirmed
                    .values()
                    .filter(|seen| now.saturating_sub(**seen) < ACK_MS)
                    .count(),
            ),
            Work::Staging(staged) => (Phase::Staging, recent_count(&staged.confirmed, now)),
            Work::Idle if self.error.is_some() => (Phase::Failed, 0),
            Work::Idle if let Some(active) = &self.active => {
                let confirmed = recent_count(&self.active_confirmed, now);
                let phase = if active.valid_until <= now {
                    Phase::Failed
                } else if confirmed == entries && entries != 0 {
                    Phase::Ready
                } else {
                    Phase::Staging
                };
                (phase, confirmed)
            }
            Work::Idle if self.domain.is_some() => (Phase::Waiting, 0),
            Work::Idle => (Phase::Unconfigured, 0),
        };
        Status {
            domain: match &self.work {
                Work::Staging(staged) => Some(staged.certificate.domain.clone()),
                _ => self.domain.clone(),
            },
            automatic: match &self.work {
                Work::Staging(staged) => Some(!staged.uploaded),
                _ => self.domain.as_ref().map(|_| self.acme),
            },
            phase,
            active_domain: self.active.as_ref().map(|item| item.domain.clone()),
            valid_until: self.active.as_ref().map(|item| item.valid_until),
            error: self.error,
            entries,
            confirmed,
        }
    }
}

fn recently_seen(seen: &BTreeMap<i64, i64>, id: &i64, now: i64) -> bool {
    seen.get(id)
        .is_some_and(|at| now.saturating_sub(*at) < ACK_MS)
}

fn recent_count(seen: &BTreeMap<i64, i64>, now: i64) -> usize {
    seen.values()
        .filter(|at| now.saturating_sub(**at) < ACK_MS)
        .count()
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/platform/domain-certificate",
        get(status).put(configure),
    )
}

async fn now(conn: &impl ConnectionTrait) -> Result<i64> {
    cluster_info::Entity::find_by_id(1)
        .select_only()
        .expr_as(db::now_expr(conn.get_database_backend()), "now_ms")
        .into_tuple::<i64>()
        .one(conn)
        .await?
        .ok_or_else(|| broken("cluster certificate clock is unavailable"))
}

async fn entries(conn: &impl ConnectionTrait) -> Result<Entries> {
    super::active(conn)
        .await?
        .into_iter()
        .map(|node| {
            let place = serde_json::from_str(&node.place)
                .map_err(|_| broken("invalid cluster entry address"))?;
            Ok((node.id, (place, node.domain)))
        })
        .collect()
}

async fn load(
    s: &AppState,
    conn: &impl ConnectionTrait,
) -> Result<(Option<records::Model>, Lifecycle)> {
    let row = records::Entity::find_by_id(KEY).one(conn).await?;
    let state = match &row {
        Some(row) => serde_json::from_str(&s.vault.open_secret(&row.value, KEY)?)
            .map_err(|_| broken("invalid domain certificate state"))?,
        None => Lifecycle::default(),
    };
    Ok((row, state))
}

async fn save(
    s: &AppState,
    tx: &DatabaseTransaction,
    row: Option<records::Model>,
    state: &Lifecycle,
    now: i64,
    actor: i64,
) -> Result<()> {
    let plain = serde_json::to_string(state)
        .map_err(|_| broken("cannot encode the domain certificate state"))?;
    let value = s.vault.seal(&plain, KEY)?;
    if let Some(row) = row {
        let revision = row
            .revision
            .checked_add(1)
            .ok_or_else(|| broken("domain certificate revision overflow"))?;
        let mut model = row.into_active_model();
        model.value = Set(value);
        model.updated_at = Set(now);
        model.updated_by = Set(actor);
        model.revision = Set(revision);
        model.update(tx).await?;
    } else {
        records::Entity::insert(records::ActiveModel {
            name: Set(KEY.into()),
            value: Set(value),
            fence: Set(String::new()),
            member: Set(String::new()),
            revision: Set(1),
            expires_at: Set(i64::MAX),
            created_at: Set(now),
            created_by: Set(actor),
            updated_at: Set(now),
            updated_by: Set(actor),
            ..Default::default()
        })
        .exec(tx)
        .await?;
    }
    Ok(())
}

/// Seals the certificate and the account key with the current master key.
pub(super) async fn reseal(s: &AppState, tx: &DatabaseTransaction) -> Result<()> {
    let (row, state) = load(s, tx).await?;
    if row.is_some() {
        save(s, tx, row, &state, now(tx).await?, 0).await?;
    }
    Ok(())
}

async fn status(State(s): State<AppState>, _: SystemAdmin) -> Result<Json<Status>> {
    Ok(Json(overview_status(&s).await?))
}

pub(super) async fn overview_status(s: &AppState) -> Result<Status> {
    let (row, mut state) = load(s, &s.db).await?;
    if row.is_none() {
        return Ok(Status::default());
    }
    let entries = entries(&s.db).await?;
    let now = now(&s.db).await?;
    state.advance(now, &entries);
    Ok(state.status(entries.len(), now))
}

pub(super) async fn configure_initial(
    s: &AppState,
    tx: &DatabaseTransaction,
    name: &str,
) -> Result<()> {
    let (row, mut state) = load(s, tx).await?;
    if row.is_none() && domain::domain_name(name) {
        state.domain = Some(name.to_ascii_lowercase());
        state.acme = true;
        save(s, tx, row, &state, now(tx).await?, 0).await?;
    }
    Ok(())
}

pub(super) async fn configure_address(
    s: &AppState,
    tx: &DatabaseTransaction,
    old: Option<&str>,
    new: Option<&str>,
) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let (row, mut state) = load(s, tx).await?;
    if state.domain.as_deref() == new || (new.is_none() && state.domain.as_deref() != old) {
        return Ok(());
    }
    let now = now(tx).await?;
    state.next_generation()?;
    state.domain = new.map(str::to_ascii_lowercase);
    state.acme = new.is_some();
    if new.is_none() {
        state.active = None;
        state.active_confirmed.clear();
    }
    state.work = Work::Idle;
    state.next_attempt = now;
    state.error = None;
    save(s, tx, row, &state, now, 0).await
}

async fn configure(
    State(s): State<AppState>,
    _: SystemAdmin,
    proof: Reauthenticated,
    Json(body): Json<Request>,
) -> Result<Json<Status>> {
    let tx = s.db.begin().await?;
    platform::lock(&tx).await?;
    platform::check_admin(&tx, &proof.admin).await?;
    known(lock(&tx).await?)?;
    proof.require(Operation::ChangeDomainCertificate, None)?;
    configure_locked(&s, tx, &proof.admin.0.user, body).await
}

pub(super) async fn local(
    State(s): State<AppState>,
    operator: LocalOperator,
    Json(proof): Json<SignedCall>,
) -> Result<Json<Status>> {
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    authenticate_call(&tx, domain::LOCAL, &proof).await?;
    let body = serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    configure_locked(&s, tx, &operator.0, body).await
}

async fn configure_locked(
    s: &AppState,
    tx: DatabaseTransaction,
    actor: &User,
    body: Request,
) -> Result<Json<Status>> {
    let name = match &body {
        Request::Acme { domain } | Request::Upload { domain, .. } => domain.to_ascii_lowercase(),
    };
    if !domain::domain_name(&name) {
        return Err(message(
            StatusCode::BAD_REQUEST,
            "domainCertificateInvalidName",
        ));
    }
    let (row, mut state) = load(s, &tx).await?;
    let entries = entries(&tx).await?;
    let now = now(&tx).await?;
    let acme = matches!(&body, Request::Acme { .. });
    if let Request::Upload {
        certificate,
        private_key,
        ..
    } = body
    {
        let candidate = match validate(
            state.next_generation()?,
            name.clone(),
            certificate,
            private_key,
        ) {
            Ok(candidate) => candidate,
            Err(error) => {
                // Keep the prior configuration (including its renewal schedule).
                // Record only the sanitized failure, never invalid key material.
                state.generation -= 1;
                state.error = Some(Failure::IssuedCertificateInvalid);
                save(s, &tx, row, &state, now, actor.id.into()).await?;
                tx.commit().await?;
                return Err(error);
            }
        };
        state.stage(candidate, now, entries.clone(), true);
    } else {
        state.next_generation()?;
        state.work = Work::Idle;
        state.domain = Some(name.clone());
        state.acme = true;
        state.next_attempt = now;
    }
    state.error = None;
    save(s, &tx, row, &state, now, actor.id.into()).await?;
    platform::audit(
        s,
        &tx,
        actor,
        "configure",
        "domain_certificate",
        1.into(),
        serde_json::json!({"domain": name, "mode": if acme { "acme" } else { "upload" }}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(state.status(entries.len(), now)))
}

fn message(status: StatusCode, key: &'static str) -> ApiError {
    ApiError::localized(
        status,
        crate::i18n::Message::new(format!("deployment.{key}")),
    )
}

fn validate(
    generation: u64,
    domain: String,
    certificate: String,
    private_key: Secret,
) -> Result<Certificate> {
    let mut candidate = Certificate {
        generation,
        domain,
        certificate,
        private_key,
        valid_until: 0,
    };
    let (_, until) = domain::validation::check(&candidate).map_err(|_| {
        message(
            StatusCode::BAD_REQUEST,
            "domainCertificateInvalidCertificate",
        )
    })?;
    candidate.valid_until = until;
    Ok(candidate)
}

pub(super) async fn entry(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<([(header::HeaderName, &'static str); 1], Json<EntryReply>)> {
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    let node = authenticate_call(&tx, domain::ENTRY, &proof).await?;
    let body: EntryReport =
        serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let (row, mut state) = load(&s, &tx).await?;
    let previous = state.clone();
    let now = now(&tx).await?;
    let entries = entries(&tx).await?;
    state.advance(now, &entries);
    let timely = clock_ok(now, proof.sent_at);
    if timely && entries.contains_key(&node.id) {
        state.report(node.id, &body, proof.sent_at.min(now), now);
    }
    let status_entries = entries.len();
    // Reports can arrive through a peer when an entry has no local server.
    // Only the server running on the reporting member may take its lease.
    let local = std::env::var("FERRY_CLUSTER_MEMBER").is_ok_and(|id| id == node.id.to_string());
    let grant = if local
        && body.claim
        && clock_ok(now, db::now())
        && timely
        && !super::health::clock_skewed(&tx, &node.id.to_string()).await?
    {
        state.begin(node.id, entries, now)?
    } else {
        None
    };
    let challenge = match &state.work {
        Work::Issuing(order) => order.challenge.clone(),
        _ => None,
    };
    let (staging_generation, staged) = match &state.work {
        Work::Staging(staged) => {
            let generation = staged.certificate.generation;
            (
                Some(generation),
                (body.staged != Some(generation)).then(|| staged.certificate.clone()),
            )
        }
        _ => (None, None),
    };
    let activating = match &state.work {
        Work::Staging(staged) if staged.activating => Some(&staged.certificate),
        _ => None,
    };
    let desired = activating
        .or(state.active.as_ref())
        .filter(|item| item.valid_until > now);
    let active_generation = desired.map(|item| item.generation);
    let active = desired
        .filter(|item| body.active != Some(item.generation))
        .cloned();
    if state != previous {
        save(&s, &tx, row, &state, now, 0).await?;
    }
    tx.commit().await?;
    if let Some(grant) = grant {
        tokio::spawn(issue(s, node.id, grant));
    }
    Ok((
        NO_STORE,
        Json(EntryReply {
            status: state.status(status_entries, now),
            challenge,
            staging_generation,
            staged,
            active_generation,
            active,
        }),
    ))
}

async fn issue(s: AppState, holder: i64, grant: Grant) {
    let generation = grant.generation;
    let update = |change| update_order(&s, holder, generation, change);
    let result = tokio::time::timeout(ORDER_LIMIT, acme::issue(grant, update)).await;
    if let Err(error) = result.unwrap_or(Err(Failure::LeaseExpired)) {
        let _ = update_order(&s, holder, generation, OrderChange::Failed(error)).await;
    }
}

fn clock_ok(reference: i64, local: i64) -> bool {
    reference.abs_diff(local) <= CLOCK_LIMIT_MS
}

async fn update_order(
    s: &AppState,
    holder: i64,
    generation: u64,
    change: OrderChange,
) -> Result<bool> {
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    let (row, mut state) = load(s, &tx).await?;
    let entries = entries(&tx).await?;
    let now = now(&tx).await?;
    let previous = state.clone();
    state.advance(now, &entries);
    let outcome = if clock_ok(now, db::now()) || matches!(&change, OrderChange::Failed(_)) {
        apply_order(&mut state, holder, generation, change, now, entries)
    } else {
        return Ok(false);
    };
    if state != previous {
        save(s, &tx, row, &state, now, 0).await?;
    }
    tx.commit().await?;
    match outcome {
        Ok(()) => Ok(true),
        Err(error) if error.0 == StatusCode::CONFLICT => Ok(false),
        Err(error) => Err(error),
    }
}

fn apply_order(
    state: &mut Lifecycle,
    caller: i64,
    generation: u64,
    change: OrderChange,
    now: i64,
    entries: Entries,
) -> Result<()> {
    let expired = || message(StatusCode::CONFLICT, "domainCertificateLeaseExpired");
    let Work::Issuing(order) = &mut state.work else {
        return Err(expired());
    };
    if state.generation != generation
        || order.holder != caller
        || order.lease_until <= now
        || order.deadline <= now
        || order.entries != entries
        || !entries.contains_key(&caller)
    {
        return Err(expired());
    }
    let name = state.domain.as_deref().ok_or_else(expired)?;
    match change {
        OrderChange::Open { order_url } => {
            let url = reqwest::Url::parse(&order_url)
                .map_err(|_| ApiError::bad("invalid ACME order URL"))?;
            if order_url.len() > 2_048
                || !matches!(url.scheme(), "http" | "https")
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
                || order.url.as_ref().is_some_and(|old| *old != order_url)
            {
                return Err(ApiError::bad("invalid ACME order URL"));
            }
            order.url = Some(order_url);
        }
        OrderChange::Challenge(mut challenge) => {
            if order.url.is_none()
                || challenge.generation != generation
                || challenge.domain != name
                || !challenge.valid()
            {
                return Err(ApiError::bad("invalid ACME challenge"));
            }
            challenge.expires_at = order.deadline;
            if order
                .challenge
                .as_ref()
                .is_some_and(|old| *old != challenge)
            {
                return Err(ApiError::conflict("the ACME order already has a challenge"));
            }
            order.challenge = Some(challenge);
        }
        OrderChange::CheckChallenge => {
            let ready = order.challenge.is_some()
                && !entries.is_empty()
                && entries
                    .keys()
                    .all(|entry| recently_seen(&order.confirmed, entry, now));
            if !ready {
                return Err(message(
                    StatusCode::CONFLICT,
                    "domainCertificateChallengePending",
                ));
            }
            order.challenge_checked = true;
        }
        OrderChange::CheckLease => {}
        OrderChange::Stage {
            certificate,
            private_key,
        } => {
            if order.url.is_none() || (order.challenge.is_some() && !order.challenge_checked) {
                return Err(ApiError::conflict(
                    "the ACME order has not passed its entry checks",
                ));
            }
            match validate(generation, name.to_owned(), certificate, private_key) {
                Ok(candidate) => state.stage(candidate, now, entries, false),
                Err(error) => {
                    state.fail(Failure::IssuedCertificateInvalid, now + RETRY_MS);
                    return Err(error);
                }
            }
            return Ok(());
        }
        OrderChange::Failed(error) => {
            state.fail(error, now + RETRY_MS);
            return Ok(());
        }
    }
    order.lease_until = (now + LEASE_MS).min(order.deadline);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Entries {
        [1, 2]
            .into_iter()
            .map(|id| {
                let place = Place {
                    private: vec![format!("192.0.2.{id}").parse().unwrap()],
                    public: Vec::new(),
                    port: 443,
                    cluster_port: 7443,
                };
                (id, (place, "cluster.example".into()))
            })
            .collect()
    }

    fn report(
        challenge: Option<Challenge>,
        staged: Option<u64>,
        active: Option<u64>,
    ) -> EntryReport {
        EntryReport {
            challenge,
            staged,
            active,
            claim: false,
        }
    }

    fn certificate(generation: u64) -> Certificate {
        Certificate {
            generation,
            domain: "cluster.example".into(),
            certificate: String::new(),
            private_key: Secret(String::new()),
            valid_until: 10 * RENEW_MAX_MS,
        }
    }

    #[test]
    fn issuing_requires_fresh_confirmation_from_every_current_entry_and_fences_stale_owners() {
        let mut state = Lifecycle {
            domain: Some("cluster.example".into()),
            acme: true,
            ..Default::default()
        };
        let entries = entries();
        let grant = state.begin(1, entries.clone(), 0).unwrap().unwrap();
        assert!(state.begin(2, entries.clone(), 1).unwrap().is_none());
        let mut challenge = Challenge {
            generation: grant.generation,
            token: "0123456789abcdefghijkl".into(),
            value: format!("0123456789abcdefghijkl.{}", "x".repeat(43)),
            domain: grant.domain,
            expires_at: 0,
        };
        let update = |state: &mut Lifecycle, at, change| {
            apply_order(state, 1, grant.generation, change, at, entries.clone())
        };
        assert!(
            update(
                &mut state,
                1,
                OrderChange::Open {
                    order_url: "https://issuer.example/order/1".into(),
                }
            )
            .is_ok()
        );
        assert!(update(&mut state, 2, OrderChange::Challenge(challenge.clone())).is_ok());
        challenge.expires_at = ATTEMPT_MS;
        state.report(1, &report(Some(challenge.clone()), None, None), 2, 2);
        assert!(update(&mut state, 3, OrderChange::CheckChallenge).is_err());
        state.report(2, &report(Some(challenge.clone()), None, None), 3, 3);
        assert!(update(&mut state, ACK_MS + 2, OrderChange::CheckChallenge).is_err());
        state.report(
            1,
            &report(Some(challenge), None, None),
            ACK_MS + 2,
            ACK_MS + 2,
        );
        assert!(update(&mut state, ACK_MS + 2, OrderChange::CheckChallenge).is_ok());

        let expired = LEASE_MS + ACK_MS + 2;
        assert!(
            update(
                &mut state,
                expired,
                OrderChange::Stage {
                    certificate: String::new(),
                    private_key: Secret(String::new()),
                }
            )
            .is_err()
        );
        state.advance(expired, &entries);
        let new = state.begin(2, entries.clone(), expired).unwrap().unwrap();
        assert!(new.generation > grant.generation);
        assert!(
            update(
                &mut state,
                expired,
                OrderChange::Failed(Failure::Validation)
            )
            .is_err()
        );
        assert!(matches!(state.work, Work::Issuing(Order { holder: 2, .. })));
    }

    #[test]
    fn failed_staging_preserves_the_live_certificate_and_ready_requires_every_activation() {
        let entries = entries();
        let old = certificate(1);
        let mut state = Lifecycle {
            active: Some(old.clone()),
            acme: true,
            ..Default::default()
        };
        state.stage(certificate(2), 0, entries.clone(), true);
        state.report(1, &report(None, Some(2), Some(1)), 1, 1);
        state.advance(STAGE_MS, &entries);
        assert!(state.active.as_ref() == Some(&old));
        let failed = state.status(2, STAGE_MS);
        assert_eq!(failed.phase, Phase::Failed);
        assert_eq!(failed.error, Some(Failure::StagingExpired));
        assert_eq!(failed.valid_until, Some(old.valid_until));

        let now = STAGE_MS + 1;
        state.stage(certificate(3), now, entries.clone(), true);
        assert_eq!(state.status(2, now).automatic, Some(false));
        state.report(1, &report(None, Some(3), Some(1)), now, now);
        assert_eq!(state.active.as_ref().unwrap().generation, 1);
        state.report(2, &report(None, Some(3), Some(1)), now, now);
        state.report(1, &report(None, Some(3), Some(3)), now, now);
        assert_eq!(state.status(2, now).phase, Phase::Staging);
        state.advance(now + STAGE_MS, &entries);
        assert_eq!(state.active.as_ref().unwrap().generation, 1);
        assert!(state.acme);
        assert_eq!(state.status(2, now + STAGE_MS).phase, Phase::Failed);

        let now = now + STAGE_MS + 1;
        state.stage(certificate(4), now, entries, true);
        state.report(1, &report(None, Some(4), Some(1)), now, now);
        state.report(2, &report(None, Some(4), Some(1)), now, now);
        state.report(1, &report(None, Some(4), Some(4)), now, now);
        assert_eq!(state.active.as_ref().unwrap().generation, 1);
        state.report(2, &report(None, Some(4), Some(4)), now, now);
        assert_eq!(state.active.as_ref().unwrap().generation, 4);
        assert!(!state.acme);
        assert_eq!(
            state.next_attempt,
            certificate(4).valid_until - RENEW_MAX_MS
        );
        assert_eq!(state.status(2, now).phase, Phase::Ready);
    }
}
