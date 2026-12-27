use super::*;
use crate::entities::cluster_nodes as members;
use sea_orm::sea_query::ExprTrait;
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::io::{AsyncRead, AsyncSeekExt};

const SECOND_COPY_WAIT: Duration = Duration::from_secs(10);
const REPAIR_EVERY: Duration = Duration::from_secs(600);
const BAD: &str = "bad";

#[derive(Default)]
pub(super) struct Repair {
    running: AtomicBool,
    repaired: AtomicU64,
}

pub(super) enum Confirmation {
    Database(i64),
    TwoHosts,
}

pub(super) fn confirmation_rule(database: Option<i64>, protected: bool) -> Result<Confirmation> {
    if protected {
        Ok(Confirmation::TwoHosts)
    } else {
        database
            .map(Confirmation::Database)
            .ok_or_else(|| fault("database host is unknown"))
    }
}

impl Confirmation {
    fn database_protected(&self) -> bool {
        matches!(self, Self::TwoHosts)
    }

    pub(super) async fn check(
        &self,
        db: &impl ConnectionTrait,
        object: &str,
        publisher: Option<&str>,
    ) -> Result<()> {
        let replicas = durable_copies(db, object).await?;
        let active = active_members(db).await?;
        let replicas: Vec<_> = replicas
            .into_iter()
            .filter(|copy| active.is_empty() || active.iter().any(|host| host.id == copy.node_id))
            .collect();
        let required: Vec<_> = match self {
            Self::Database(host) => replicas
                .iter()
                .filter(|copy| copy.node_id == *host)
                .collect(),
            Self::TwoHosts => replicas.iter().take(2).collect(),
        };
        let needed = if self.database_protected() { 2 } else { 1 };
        if required.len() != needed {
            return Err(fault(
                "cluster file confirmation has insufficient durable copies",
            ));
        }
        if let Some(publisher) = publisher {
            for copy in required
                .into_iter()
                .filter(|copy| copy.writer_boot != publisher)
            {
                let fenced = leases::Entity::update_many()
                    .col_expr(leases::Column::Fence, Expr::value(id()))
                    .filter(leases::Column::Name.eq(format!("node.{}", copy.writer_boot)))
                    .filter(leases::Column::Member.eq(copy.node_id.to_string()))
                    .exec(db)
                    .await
                    .map_err(fault)?;
                if fenced.rows_affected != 1 {
                    return Err(fault(
                        "file replica lost its receiving lease before publication",
                    ));
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn file_body<R: AsyncRead + Unpin + Send + 'static>(reader: R) -> Body {
    stream::try_unfold(reader, |mut reader| async move {
        let mut buffer = vec![0; 64 * 1024];
        let read = reader.read(&mut buffer).await.map_err(fault)?;
        buffer.truncate(read);
        Ok((read != 0).then(|| (Bytes::from(buffer), reader)))
    })
    .boxed()
}

pub(super) async fn read_remote(
    peers: Arc<dyn PeerFiles>,
    copies: impl Iterator<Item = copies::Model>,
    range: Range<u64>,
) -> Option<Body> {
    let mut copies: std::collections::VecDeque<_> = copies.collect();
    let mut first = None;
    while let Some(copy) = copies.pop_front() {
        if let Ok(body) = peers.read(&copy, range.clone()).await {
            first = Some(body);
            break;
        }
    }
    Some(
        stream::try_unfold(
            (first?, copies, peers, range),
            |(mut body, mut copies, peers, mut range)| async move {
                while !range.is_empty() {
                    match body.next().await {
                        Some(Ok(bytes)) if bytes.len() as u64 <= range.end - range.start => {
                            range.start += bytes.len() as u64;
                            return Ok(Some((bytes, (body, copies, peers, range))));
                        }
                        _ => {
                            let mut replacement = None;
                            while let Some(copy) = copies.pop_front() {
                                if let Ok(other) = peers.read(&copy, range.clone()).await {
                                    replacement = Some(other);
                                    break;
                                }
                            }
                            body = replacement
                                .ok_or_else(|| fault("all copies of this file stream failed"))?;
                        }
                    }
                }
                Ok(None)
            },
        )
        .boxed(),
    )
}

async fn active_members(db: &impl ConnectionTrait) -> Result<Vec<members::Model>> {
    members::Entity::find()
        .filter(members::Column::State.eq("active"))
        .order_by_asc(members::Column::Id)
        .all(db)
        .await
        .map_err(fault)
}

async fn durable_copies(db: &impl ConnectionTrait, object: &str) -> Result<Vec<copies::Model>> {
    copies::Entity::find()
        .filter(copies::Column::ObjectId.eq(object))
        .filter(copies::Column::State.eq(DURABLE))
        .order_by_asc(copies::Column::NodeId)
        .all(db)
        .await
        .map_err(fault)
}

fn metadata(row: &objects::Model) -> Result<(u64, String)> {
    let size = row
        .byte_len
        .and_then(|size| u64::try_from(size).ok())
        .ok_or_else(|| fault("invalid cluster file size"))?;
    let digest = row
        .sha256
        .as_ref()
        .filter(|digest| digest.len() == 64)
        .ok_or_else(|| fault("missing cluster file digest"))?;
    Ok((size, digest.clone()))
}

impl ClusterStore {
    pub(super) async fn confirmation(&self, db: &impl ConnectionTrait) -> Result<Confirmation> {
        if let Some(route) = self.node.database_route() {
            let authority = route
                .decision()
                .ok_or_else(|| fault("database route is closed"))?;
            let primary = authority.primary.as_deref().and_then(|id| id.parse().ok());
            return confirmation_rule(primary, authority.protected);
        }
        let nodes = active_members(db).await?;
        let mut hosts = nodes.iter().filter(|host| host.role == "database");
        let database = hosts
            .next()
            .filter(|_| hosts.next().is_none())
            .map(|host| host.id);
        let database = database.or_else(|| self.peers.is_none().then_some(self.member));
        confirmation_rule(database, false)
    }

    pub(crate) fn database_host(&self, member: i64, role: &str) -> bool {
        crate::members::database_host(self.node.database_route(), member, role)
    }

    pub(super) async fn confirm_upload(&self, object: &str) -> Result<()> {
        let rule = self.confirmation(&self.db).await?;
        let Some(peers) = &self.peers else {
            return rule.check(&self.db, object, None).await;
        };
        let hosts = active_members(&self.db).await?;
        if rule.database_protected() {
            if let Some(host) = hosts
                .iter()
                .find(|host| host.id != self.member && peers.connected(host.id))
            {
                // A missing acknowledgement may follow a committed receipt.
                // Publication will fence the receiver for this exact object.
                let _ =
                    tokio::time::timeout(SECOND_COPY_WAIT, peers.replicate(object, host.id, false))
                        .await;
            }
            return rule.check(&self.db, object, None).await;
        }
        let second_copy = async {
            for host in hosts.iter().filter(|host| host.id != self.member) {
                if peers.connected(host.id) && peers.replicate(object, host.id, false).await.is_ok()
                {
                    break;
                }
            }
        };
        match rule {
            Confirmation::Database(durable) if durable != self.member => {
                // The upload's local staging copy is already on the other host.
                if let Err(error) = peers.replicate(object, durable, false).await {
                    if self.node.database_route().is_some() {
                        let tx = self.catalogue_transaction().await?;
                        self.confirmation(&tx)
                            .await?
                            .check(&tx, object, Some(self.node.id()))
                            .await
                            .map_err(|_| error)?;
                        return tx.commit().await.map_err(fault);
                    }
                    // A lost ACK does not undo the receiver's fenced catalogue commit.
                    if rule.check(&self.db, object, None).await.is_err() {
                        peers
                            .replicate(object, durable, false)
                            .await
                            .or_else(|_| Err(error))?;
                    }
                }
            }
            _ => {
                let _ = tokio::time::timeout(SECOND_COPY_WAIT, second_copy).await;
            }
        }
        rule.check(&self.db, object, None).await
    }

    pub(crate) fn file_volume(&self) -> &str {
        &self.volume
    }

    pub(crate) async fn check_file_volume(&self) -> Result<()> {
        self.verify_volume().await
    }

    pub(crate) async fn verify_peer_volume(&self, boot: &str, volume: &str) -> Result<()> {
        let member = boot
            .split_once('.')
            .and_then(|(host, _)| host.parse::<i64>().ok())
            .ok_or_else(|| fault("invalid file peer boot"))?;
        if !valid_id(volume)
            || copies::Entity::find()
                .filter(copies::Column::NodeId.eq(member))
                .filter(copies::Column::VolumeId.ne(volume))
                .filter(copies::Column::State.eq(DURABLE))
                .one(&self.db)
                .await
                .map_err(fault)?
                .is_some()
        {
            return Err(fault("file peer volume differs from the catalogue"));
        }
        Ok(())
    }

    pub(crate) async fn verify_file_peer(&self, boot: &str) -> Result<()> {
        if !self.node.held() {
            return Err(fault("local file lease is no longer held"));
        }
        let host = boot
            .split_once('.')
            .and_then(|(host, _)| host.parse::<i64>().ok())
            .ok_or_else(|| fault("invalid file peer boot"))?;
        if members::Entity::find_by_id(host)
            .filter(members::Column::State.eq("active"))
            .one(&self.db)
            .await
            .map_err(fault)?
            .is_none()
            || leases::Entity::find_by_id(format!("node.{boot}"))
                .filter(leases::Column::Member.eq(host.to_string()))
                .one(&self.db)
                .await
                .map_err(fault)?
                .is_none()
        {
            return Err(fault("file peer has no active member lease"));
        }
        Ok(())
    }

    async fn file_object(&self, id: &str, db: &impl ConnectionTrait) -> Result<objects::Model> {
        if !valid_id(id) {
            return Err(fault("invalid file object"));
        }
        objects::Entity::find_by_id(id)
            .filter(objects::Column::State.is_in([WRITING, READY]))
            .one(db)
            .await
            .map_err(fault)?
            .ok_or_else(|| fault("file object unavailable"))
    }

    async fn local_body(&self, copy: &copies::Model, size: u64, range: Range<u64>) -> Result<Body> {
        self.verify_volume().await?;
        if copy.volume_id != self.volume || range.start > range.end || range.end > size {
            return Err(fault("invalid cluster file volume or range"));
        }
        let mut file = fs::File::open(self.copy_path(&copy.object_id, &copy.attempt_id)?)
            .await
            .map_err(fault)?;
        if file.metadata().await.map_err(fault)?.len() != size {
            return Err(fault("cluster file length differs from catalogue"));
        }
        file.seek(io::SeekFrom::Start(range.start))
            .await
            .map_err(fault)?;
        Ok(file_body(file.take(range.end - range.start)))
    }

    async fn source(&self, object: &str, size: u64, repair: bool) -> Result<Body> {
        let replicas = durable_copies(&self.db, object).await?;
        if let Some(local) = replicas.iter().find(|copy| copy.node_id == self.member)
            && let Ok(body) = self.local_body(local, size, 0..size).await
        {
            return Ok(body);
        }
        if repair && let Some(peers) = &self.peers {
            for copy in replicas.iter().filter(|copy| copy.node_id != self.member) {
                if let Ok(body) = peers.read_repair(copy, 0..size).await {
                    return Ok(body);
                }
            }
        }
        Err(fault("no source for cluster file replica"))
    }

    pub(crate) async fn prepare_replica(
        &self,
        object: &str,
        host: i64,
        boot: &str,
        volume: &str,
        repair: bool,
    ) -> Result<(copies::Model, Body)> {
        if host == self.member
            || !valid_id(volume)
            || boot.split_once('.').and_then(|(host, _)| host.parse().ok()) != Some(host)
        {
            return Err(fault("wrong replica target identity"));
        }
        self.verify_file_peer(boot).await?;
        let row = self.file_object(object, &self.db).await?;
        let (size, _) = metadata(&row)?;
        let body = self.source(object, size, repair).await?;
        let tx = self.transaction().await?;
        let copy = self
            .register_replica(&tx, object, host, boot, volume)
            .await?;
        tx.commit().await.map_err(fault)?;
        Ok((copy, body))
    }

    async fn register_replica(
        &self,
        tx: &DatabaseTransaction,
        object: &str,
        host: i64,
        boot: &str,
        volume: &str,
    ) -> Result<copies::Model> {
        self.file_object(object, tx).await?;
        let existing = copies::Entity::find_by_id((object.to_owned(), host))
            .one(tx)
            .await
            .map_err(fault)?;
        let now = crate::db::now();
        let attempt = id();
        if let Some(old) = existing {
            let changed = copies::Entity::update_many()
                .col_expr(copies::Column::AttemptId, Expr::value(&attempt))
                .col_expr(copies::Column::VolumeId, Expr::value(volume))
                .col_expr(copies::Column::WriterBoot, Expr::value(boot))
                .col_expr(copies::Column::State, Expr::value(WRITING))
                .col_expr(copies::Column::UpdatedAt, Expr::value(now))
                .filter(copies::Column::AttemptId.eq(old.attempt_id))
                .filter(copies::Column::State.ne(DURABLE))
                .exec(tx)
                .await
                .map_err(fault)?;
            if changed.rows_affected != 1 {
                return Err(fault("replica target already has a durable copy"));
            }
        } else {
            copies::Entity::insert(copies::ActiveModel {
                object_id: Set(object.to_owned()),
                node_id: Set(host),
                attempt_id: Set(attempt.clone()),
                volume_id: Set(volume.to_owned()),
                writer_boot: Set(boot.to_owned()),
                state: Set(WRITING.into()),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            })
            .exec(tx)
            .await
            .map_err(fault)?;
        }
        copies::Entity::find_by_id((object.to_owned(), host))
            .filter(copies::Column::AttemptId.eq(attempt))
            .one(tx)
            .await
            .map_err(fault)?
            .ok_or_else(|| fault("file attempt disappeared"))
    }

    pub(crate) async fn receive_attempt(
        &self,
        object: &str,
        attempt: &str,
        sender: &str,
        volume: &str,
    ) -> Result<(copies::Model, u64, String)> {
        if !valid_id(attempt) || !valid_id(volume) {
            return Err(fault("invalid file attempt or source volume"));
        }
        let row = self.file_object(object, &self.db).await?;
        let sender_id = sender
            .split_once('.')
            .and_then(|(host, _)| host.parse::<i64>().ok())
            .ok_or_else(|| fault("invalid file source"))?;
        let source = copies::Entity::find_by_id((object.to_owned(), sender_id))
            .filter(copies::Column::State.eq(DURABLE))
            .one(&self.db)
            .await
            .map_err(fault)?;
        if source.as_ref().is_some_and(|copy| copy.volume_id != volume)
            || (row.state == WRITING && (row.writer_boot != sender || source.is_none()))
        {
            return Err(fault("file source does not match catalogue"));
        }
        let copy = copies::Entity::find_by_id((object.to_owned(), self.member))
            .filter(copies::Column::AttemptId.eq(attempt))
            .filter(copies::Column::VolumeId.eq(&self.volume))
            .filter(copies::Column::WriterBoot.eq(self.node.id()))
            .filter(copies::Column::State.eq(WRITING))
            .one(&self.db)
            .await
            .map_err(fault)?
            .ok_or_else(|| fault("file attempt does not match catalogue"))?;
        let (size, digest) = metadata(&row)?;
        Ok((copy, size, digest))
    }

    pub(crate) async fn install_replica(
        &self,
        copy: &copies::Model,
        size: u64,
        digest: &str,
        body: Body,
    ) -> Result<()> {
        let directory = self.object_dir(&copy.object_id)?;
        fs::create_dir_all(&directory).await.map_err(fault)?;
        sync_dir(&self.root).await.map_err(fault)?;
        let work = self.work_path(&copy.object_id, &copy.attempt_id)?;
        fs::create_dir(&work).await.map_err(fault)?;
        sync_dir(&directory).await.map_err(fault)?;
        let (actual_size, actual_digest) = self
            .install_payload(
                &copy.object_id,
                &copy.attempt_id,
                body,
                Some((size, digest)),
            )
            .await?;
        let tx = self.transaction().await?;
        let row = self.file_object(&copy.object_id, &tx).await?;
        if metadata(&row)? != (actual_size as u64, actual_digest) {
            return Err(fault("file metadata changed during replication"));
        }
        let changed = copies::Entity::update_many()
            .col_expr(copies::Column::State, Expr::value(DURABLE))
            .col_expr(copies::Column::UpdatedAt, Expr::value(crate::db::now()))
            .filter(copies::Column::ObjectId.eq(&copy.object_id))
            .filter(copies::Column::NodeId.eq(self.member))
            .filter(copies::Column::VolumeId.eq(&self.volume))
            .filter(copies::Column::AttemptId.eq(&copy.attempt_id))
            .filter(copies::Column::WriterBoot.eq(self.node.id()))
            .filter(copies::Column::State.eq(WRITING))
            .exec(&tx)
            .await
            .map_err(fault)?;
        if changed.rows_affected != 1 {
            return Err(fault(
                "file replica was superseded before durability confirmation",
            ));
        }
        tx.commit().await.map_err(fault)
    }

    pub(crate) async fn serve_file(
        &self,
        object: &str,
        attempt: &str,
        range: Range<u64>,
    ) -> Result<Body> {
        let row = self.file_object(object, &self.db).await?;
        let copy = copies::Entity::find_by_id((object.to_owned(), self.member))
            .filter(copies::Column::AttemptId.eq(attempt))
            .filter(copies::Column::State.eq(DURABLE))
            .one(&self.db)
            .await
            .map_err(fault)?
            .ok_or_else(|| fault("file copy is unavailable"))?;
        self.local_body(&copy, metadata(&row)?.0, range).await
    }

    pub(crate) fn start_repair(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut previous = None;
            let mut deadline = tokio::time::Instant::now();
            let mut scrub_after = String::new();
            while let Some(store) = weak.upgrade().filter(|store| store.node.held()) {
                if let Ok(hosts) = active_members(&store.db).await {
                    let view = hosts
                        .iter()
                        .map(|host| (host.id, store.connected(host.id)))
                        .collect::<Vec<_>>();
                    let bad = store
                        .scrub_next(&mut scrub_after)
                        .await
                        .unwrap_or_else(|error| {
                            tracing::warn!(%error, "cluster file inspection failed");
                            false
                        });
                    if bad
                        && let Ok(row) = store.file_object(&scrub_after, &store.db).await
                        && let Ok(copies) = durable_copies(&store.db, &row.id).await
                        && copies
                            .iter()
                            .filter(|copy| hosts.iter().any(|host| host.id == copy.node_id))
                            .count()
                            < hosts.len().min(2)
                    {
                        let _ = store.repair_local(&row).await;
                    }
                    if bad
                        || previous.as_ref() != Some(&view)
                        || tokio::time::Instant::now() >= deadline
                    {
                        store.repair.running.store(true, Ordering::Relaxed);
                        let result = store.repair_files(&hosts, None).await;
                        store.repair.running.store(false, Ordering::Relaxed);
                        if let Err(ref error) = result {
                            tracing::warn!(%error, "cluster file repair failed");
                        }
                        let retry = result.unwrap_or(true);
                        deadline = tokio::time::Instant::now()
                            + if retry {
                                Duration::from_secs(15)
                            } else {
                                REPAIR_EVERY
                            };
                        previous = Some(view);
                    }
                }
                drop(store);
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    fn connected(&self, member: i64) -> bool {
        member == self.member
            || self
                .peers
                .as_ref()
                .is_some_and(|peers| peers.connected(member))
    }

    pub(super) async fn scrub_next(&self, after: &mut String) -> Result<bool> {
        let Some(copy) = copies::Entity::find()
            .filter(copies::Column::NodeId.eq(self.member))
            .filter(copies::Column::State.eq(DURABLE))
            .filter(copies::Column::ObjectId.gt(after.as_str()))
            .order_by_asc(copies::Column::ObjectId)
            .one(&self.db)
            .await
            .map_err(fault)?
        else {
            after.clear();
            return Ok(false);
        };
        after.clone_from(&copy.object_id);
        let Some(row) = objects::Entity::find_by_id(&copy.object_id)
            .filter(objects::Column::State.eq(READY))
            .one(&self.db)
            .await
            .map_err(fault)?
        else {
            return Ok(false);
        };
        let (size, digest) = metadata(&row)?;
        let inspect = async {
            let mut body = self.local_body(&copy, size, 0..size).await?;
            let mut sha = Sha256::new();
            let mut length = 0;
            while let Some(bytes) = body.next().await {
                if !self.node.held() {
                    return Err(fault("cluster node lease expired during file inspection"));
                }
                let bytes = bytes?;
                length += bytes.len() as u64;
                sha.update(&bytes);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, Error>(length == size && hex::encode(sha.finalize()) == digest)
        };
        if inspect.await.unwrap_or(false) {
            return Ok(false);
        }
        let tx = self.catalogue_transaction().await?;
        let changed = copies::Entity::update_many()
            .col_expr(copies::Column::State, Expr::value(BAD))
            .col_expr(copies::Column::UpdatedAt, Expr::value(crate::db::now()))
            .filter(copies::Column::AttemptId.eq(copy.attempt_id))
            .filter(copies::Column::State.eq(DURABLE))
            .exec(&tx)
            .await
            .map_err(fault)?;
        tx.commit().await.map_err(fault)?;
        Ok(changed.rows_affected != 0)
    }

    async fn repair_files(&self, hosts: &[members::Model], departing: Option<i64>) -> Result<bool> {
        let Some(peers) = &self.peers else {
            return Ok(false);
        };
        let hosts: BTreeSet<_> = hosts
            .iter()
            .map(|host| host.id)
            .filter(|host| Some(*host) != departing)
            .collect();
        let desired = hosts.len().min(2);
        if desired == 0 {
            return Ok(false);
        }
        let mut retry = false;
        let mut after = String::new();
        loop {
            let batch = objects::Entity::find()
                .filter(objects::Column::State.eq(READY))
                .filter(objects::Column::Id.gt(&after))
                .order_by_asc(objects::Column::Id)
                .limit(100)
                .all(&self.db)
                .await
                .map_err(fault)?;
            if batch.is_empty() {
                return Ok(retry);
            }
            for row in batch {
                after.clone_from(&row.id);
                let copies = durable_copies(&self.db, &row.id).await?;
                let good: BTreeSet<_> = copies
                    .iter()
                    .map(|copy| copy.node_id)
                    .filter(|host| hosts.contains(host))
                    .collect();
                if good.len() >= desired {
                    continue;
                }
                // With a replication factor of two, only the single-copy objects
                // can make progress. The owner of that copy does ordinary repair.
                if departing.is_none() && !good.contains(&self.member) {
                    continue;
                }
                if departing.is_some() && !copies.iter().any(|copy| Some(copy.node_id) == departing)
                {
                    continue;
                }
                let mut present = good.len();
                for target in hosts
                    .difference(&good)
                    .copied()
                    .filter(|id| *id != self.member && self.connected(*id))
                {
                    if peers.replicate(&row.id, target, true).await.is_ok() {
                        self.repair.repaired.fetch_add(1, Ordering::Relaxed);
                        present += 1;
                        break;
                    }
                    retry = true;
                }
                if departing.is_some() && !good.contains(&self.member) && desired > present {
                    // The controller's own volume can be a destination when the
                    // only source is on the departing member.
                    let _ = self.repair_local(&row).await;
                }
            }
        }
    }

    async fn repair_local(&self, row: &objects::Model) -> Result<()> {
        let volume = self.volume.clone();
        let (size, sha256) = metadata(row)?;
        let body = self.source(&row.id, size, true).await?;
        let tx = self.transaction().await?;
        let copy = self
            .register_replica(&tx, &row.id, self.member, self.node.id(), &volume)
            .await?;
        tx.commit().await.map_err(fault)?;
        self.install_replica(&copy, size, &sha256, body).await
    }

    pub(crate) async fn drain(&self, member: i64) -> Result<()> {
        let hosts = active_members(&self.db).await?;
        self.repair_files(&hosts, Some(member)).await.map(|_| ())
    }

    pub(crate) fn member_connected(&self, member: i64) -> bool {
        self.connected(member)
    }

    /// Counts affected names, and the subset which would lose their last copy.
    pub(crate) async fn removal_impact(
        db: &impl ConnectionTrait,
        member: i64,
    ) -> Result<(u64, u64)> {
        let hosts: BTreeSet<_> = active_members(db)
            .await?
            .into_iter()
            .map(|row| row.id)
            .filter(|id| *id != member)
            .collect();
        let desired = hosts.len().min(2);
        let mut after = String::new();
        let mut short = 0;
        let mut lost = 0;
        loop {
            let batch = copies::Entity::find()
                .filter(copies::Column::NodeId.eq(member))
                .filter(copies::Column::State.eq(DURABLE))
                .filter(copies::Column::ObjectId.gt(&after))
                .order_by_asc(copies::Column::ObjectId)
                .limit(100)
                .all(db)
                .await
                .map_err(fault)?;
            if batch.is_empty() {
                return Ok((short, lost));
            }
            for copy in batch {
                after.clone_from(&copy.object_id);
                if objects::Entity::find_by_id(&copy.object_id)
                    .filter(objects::Column::State.eq(READY))
                    .one(db)
                    .await
                    .map_err(fault)?
                    .is_none()
                {
                    continue;
                }
                let elsewhere = durable_copies(db, &copy.object_id)
                    .await?
                    .into_iter()
                    .filter(|copy| hosts.contains(&copy.node_id))
                    .count();
                short += u64::from(elsewhere < desired);
                lost += u64::from(elsewhere == 0);
            }
        }
    }

    pub(crate) async fn missing(&self, db: &impl ConnectionTrait) -> Result<u64> {
        use sea_orm::{
            FromQueryResult,
            sea_query::{Func, Query},
        };
        let members = active_members(db).await?;
        let desired = members.len().clamp(1, 2);
        let members = members.into_iter().map(|host| host.id).collect::<Vec<_>>();
        let mut good = Query::select();
        good.expr(Func::count(Expr::col(copies::Column::NodeId)))
            .from(copies::Entity)
            .and_where(
                Expr::col(copies::Column::ObjectId).equals((objects::Entity, objects::Column::Id)),
            )
            .and_where(copies::Column::State.eq(DURABLE));
        if !members.is_empty() {
            good.and_where(copies::Column::NodeId.is_in(members));
        }
        #[derive(FromQueryResult)]
        struct Count {
            missing: i64,
        }
        let row = objects::Entity::find()
            .select_only()
            .expr_as(Func::count(Expr::col(objects::Column::Id)), "missing")
            .filter(objects::Column::State.eq(READY))
            .filter(Expr::from(good).lt(desired as i64))
            .into_model::<Count>()
            .one(db)
            .await
            .map_err(fault)?;
        Ok(row.map_or(0, |row| row.missing as u64))
    }

    pub(crate) async fn status(&self) -> Result<serde_json::Value> {
        let mut hosts = Vec::new();
        for host in active_members(&self.db).await? {
            let activation = crate::members::file_activation(&self.db, host.id)
                .await
                .map_err(|err| fault(err.1))?;
            let state = if !self.connected(host.id) {
                "offline"
            } else if self.database_host(host.id, &host.role) || activation.working() {
                "working"
            } else {
                "standby"
            };
            hosts.push(serde_json::json!({
                "id": host.id.to_string(), "name": host.name, "state": state,
                "reason": activation.reason(),
            }));
        }
        let rule = self.confirmation(&self.db).await?;
        let confirmation = match rule {
            Confirmation::Database(_) => "database_host",
            Confirmation::TwoHosts => "two_hosts",
        };
        Ok(serde_json::json!({
            "hosts": hosts,
            "missing": self.missing(&self.db).await?,
            "confirmation": confirmation,
            "database_protected": rule.database_protected(),
            "highly_available": false,
            "importing": !self.import_complete(),
            "repairing": self.repair.running.load(Ordering::Relaxed),
            "repaired": self.repair.repaired.load(Ordering::Relaxed),
        }))
    }

    pub(crate) async fn probe(&self, member: i64) -> Result<()> {
        let peers = self
            .peers
            .as_ref()
            .ok_or_else(|| fault("no file service peers"))?;
        let location = Path::parse(format!(".cluster-probe/{}", id())).map_err(fault)?;
        let attempt = self.begin(&location).await?;
        let data = Bytes::from(attempt.object.clone());
        let body = stream::iter([Ok(data.clone())]).boxed();
        let (size, digest) = self
            .install_payload(&attempt.object, &attempt.copy, body, None)
            .await?;
        self.durable(&attempt, size, digest).await?;
        peers.replicate(&attempt.object, member, false).await?;
        self.publish(&location, &attempt, PutMode::Create, false)
            .await?;
        let result = async {
            let copies = durable_copies(&self.db, &attempt.object).await?;
            let copy = copies
                .iter()
                .find(|copy| copy.node_id == member)
                .ok_or_else(|| fault("probe did not create a peer copy"))?;
            let mut body = peers.read(copy, 0..size as u64).await?;
            let mut result = Vec::new();
            while let Some(bytes) = body.next().await {
                result.extend_from_slice(&bytes?);
            }
            if data.as_ref() != result.as_slice() {
                return Err(fault("peer probe returned different bytes"));
            }
            Ok(())
        }
        .await;
        self.delete(&location).await?;
        result
    }
}
