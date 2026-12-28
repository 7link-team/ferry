use super::*;
use crate::entities::ai_step_outputs::{self as outputs, Column as O};
use ferry_protocol::agent::{Event, ToolOutputTail, valid_output_item};
use sea_orm::{
    Condition, ConnectionTrait, DatabaseTransaction, DbBackend, TransactionTrait,
    sea_query::{Expr, ExprTrait, OnConflict},
};
use std::time::Duration;
use tokio::time::Instant;

const MAX_ITEMS: usize = 8;
const MAX_TEXT: usize = 8 * 1024;
const MAX_LINES: usize = 200;
const WRITE_INTERVAL: Duration = Duration::from_secs(1);

/// One execute loop owns the admitted command IDs for its lease generation.
#[derive(Default)]
pub(super) struct Live {
    commands: HashMap<String, bool>,
    last_write: Option<Instant>,
    finished: bool,
    pending: HashMap<String, ToolOutputTail>,
}

impl Live {
    pub(super) fn observe(&mut self, event: &Event) {
        if self.finished {
            return;
        }
        match event {
            Event::Tool {
                item_id,
                name,
                state,
                ..
            } => {
                // Room for commands running at the same time; what ended is
                // known by its absence, so nothing late is taken for it.
                if state == "running"
                    && self.commands.len() >= MAX_ITEMS
                    && !self.commands.contains_key(item_id)
                    && let Some(ended) = self
                        .commands
                        .iter()
                        .find_map(|(id, active)| (!active).then(|| id.clone()))
                {
                    self.commands.remove(&ended);
                }
                if state == "running"
                    && name == "commandExecution"
                    && self.commands.len() < MAX_ITEMS
                    && valid_output_item(item_id)
                {
                    self.commands.entry(item_id.clone()).or_insert(true);
                } else if terminal(state) {
                    self.pending.remove(item_id);
                    if let Some(active) = self.commands.get_mut(item_id) {
                        *active = false;
                    } else if name == "commandExecution"
                        && self.commands.len() < MAX_ITEMS
                        && valid_output_item(item_id)
                    {
                        self.commands.insert(item_id.clone(), false);
                    }
                }
            }
            Event::Finished { .. } => {
                self.finished = true;
                self.commands.clear();
                self.pending.clear();
            }
            _ => {}
        }
    }

    pub(super) async fn write(
        &mut self,
        s: &AppState,
        turn: &turns::Model,
        owner: &str,
        items: Vec<ToolOutputTail>,
    ) -> Result<()> {
        if items.len() > MAX_ITEMS || self.finished {
            return Ok(());
        }
        for item in items {
            if item.text.len() <= MAX_TEXT
                && item.text.ends_with('\n')
                && !item.text.contains('\0')
                && item.text.bytes().filter(|&byte| byte == b'\n').count() <= MAX_LINES
                && self.commands.get(&item.item_id) == Some(&true)
            {
                self.pending.insert(item.item_id.clone(), item);
            }
        }
        self.flush(s, turn, owner).await
    }

    pub(super) fn deadline(&self) -> Option<tokio::time::Instant> {
        if self.pending.is_empty() {
            return None;
        }
        self.last_write.map(|last| last + WRITE_INTERVAL)
    }

    pub(super) async fn flush(
        &mut self,
        s: &AppState,
        turn: &turns::Model,
        owner: &str,
    ) -> Result<()> {
        if self.pending.is_empty()
            || self
                .last_write
                .is_some_and(|last| last.elapsed() < WRITE_INTERVAL)
        {
            return Ok(());
        }
        let now = db::now();
        let records: Vec<_> = self
            .pending
            .drain()
            .map(|(_, item)| item)
            .map(|item| {
                outputs::Model {
                    turn_id: turn.id,
                    item_id: item.item_id,
                    workspace_id: turn.workspace_id,
                    conversation_id: turn.conversation_id,
                    body: item.text,
                    truncated: item.truncated,
                    created_at: now,
                    updated_at: now,
                    created_by: 0,
                    updated_by: 0,
                }
                .into_active_model()
            })
            .collect();
        if records.is_empty() {
            return Ok(());
        }
        // Pace transaction starts so lock and commit time do not accumulate in
        // the next write interval. Each transaction still runs serially.
        self.last_write = Some(Instant::now());
        let (tx, current, _) = run::leased(s, turn, owner).await?;
        super::admission::dispatch(&tx, &current).await?;
        // Lock the turn so terminal transitions and lease updates cannot pass
        // the fence until the snapshot commits. SQLite is serialized by leased().
        let backend = tx.get_database_backend();
        let gate = turns::Entity::find_by_id(current.id)
            .filter(turns::Column::Version.eq(current.version))
            .filter(turns::Column::LeaseOwner.eq(owner))
            .filter(turns::Column::State.is_in(["running", "stopping"]))
            .filter(Expr::col(turns::Column::ExpiresAt).gt(db::now_expr(backend)));
        let gate = if backend == sea_orm::DbBackend::Sqlite {
            gate
        } else {
            gate.lock_exclusive()
        };
        if gate.one(&tx).await?.is_none() {
            return Err(error(StatusCode::CONFLICT, "conversations.leaseLost"));
        }
        outputs::Entity::insert_many(records)
            .on_conflict(
                OnConflict::columns([O::TurnId, O::ItemId])
                    .update_columns([O::Body, O::Truncated, O::UpdatedAt])
                    .to_owned(),
            )
            .exec_without_returning(&tx)
            .await?;
        tx.commit().await?;
        s.monitor.record_conversation_output_write();
        s.wake_conversation(turn.conversation_id, crate::state::WakeKind::Output)
            .await;
        Ok(())
    }
}

fn terminal(state: &str) -> bool {
    matches!(state, "finished" | "failed" | "cancelled" | "timed_out")
}

pub(super) async fn close_event(tx: &DatabaseTransaction, turn: i64, event: &Event) -> Result<()> {
    match event {
        Event::Tool { item_id, state, .. } if terminal(state) && valid_output_item(item_id) => {
            outputs::Entity::delete_by_id((turn, item_id.clone()))
                .exec(tx)
                .await?;
        }
        Event::Finished { .. } => delete_turn(tx, turn).await?,
        _ => {}
    }
    Ok(())
}

pub(super) async fn delete_turn(tx: &DatabaseTransaction, turn: i64) -> Result<()> {
    outputs::Entity::delete_many()
        .filter(O::TurnId.eq(turn))
        .exec(tx)
        .await?;
    Ok(())
}

pub(super) async fn delete_conversation(tx: &DatabaseTransaction, room: i64) -> Result<()> {
    outputs::Entity::delete_many()
        .filter(O::ConversationId.eq(room))
        .exec(tx)
        .await?;
    Ok(())
}

pub(super) async fn sweep(db: &sea_orm::DatabaseConnection) -> Result<()> {
    let stale = Expr::cust(
        "NOT EXISTS (SELECT 1 FROM ai_turns t WHERE t.id = ai_step_outputs.turn_id AND t.state IN ('running','stopping'))",
    );
    if db.get_database_backend() != DbBackend::MySql {
        outputs::Entity::delete_many()
            .filter(stale)
            .exec(db)
            .await?;
        return Ok(());
    }

    // InnoDB can lock live output rows while scanning a DELETE, before probing
    // their turns. Discover candidates without write locks, then use the same
    // turn-before-output lock order as the live writer.
    let candidates = outputs::Entity::find()
        .select_only()
        .column(O::TurnId)
        .distinct()
        .filter(stale)
        .order_by_asc(O::TurnId)
        .limit(128)
        .into_tuple::<i64>()
        .all(db)
        .await?;
    for id in candidates {
        let tx = db.begin().await?;
        let state = turns::Entity::find_by_id(id)
            .select_only()
            .column(turns::Column::State)
            .lock_exclusive()
            .into_tuple::<String>()
            .one(&tx)
            .await?;
        if !state.is_some_and(|state| matches!(state.as_str(), "running" | "stopping")) {
            delete_turn(&tx, id).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Selection(Vec<(i64, Vec<String>)>);

impl Selection {
    pub(super) fn parse(value: Option<&str>) -> Result<Self> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        if value.len() > 16 * 1024 {
            return Err(invalid());
        }
        let input: Vec<(String, Vec<String>)> =
            serde_json::from_str(value).map_err(|_| invalid())?;
        if input.len() > 2 {
            return Err(invalid());
        }
        let mut result = Vec::new();
        for (turn, commands) in input {
            let id = turn
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or_else(invalid)?;
            if commands.is_empty()
                || commands.len() > MAX_ITEMS
                || commands.iter().any(|id| !valid_output_item(id))
                || result.iter().any(|(turn, _)| *turn == id)
            {
                return Err(invalid());
            }
            result.push((id, commands));
        }
        Ok(Self(result))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) async fn snapshot(
        &self,
        s: &AppState,
        scope: &Scope,
        room: Id,
    ) -> Result<Vec<Value>> {
        let mut chosen = Condition::any();
        for (turn, commands) in &self.0 {
            chosen = chosen.add(
                Condition::all()
                    .add(O::TurnId.eq(*turn))
                    .add(O::ItemId.is_in(commands.clone())),
            );
        }
        let rows = outputs::Entity::find()
            .filter(O::WorkspaceId.eq(i64::from(scope.workspace_id)))
            .filter(O::ConversationId.eq(i64::from(room)))
            .filter(chosen)
            .filter(Expr::cust(
                "EXISTS (SELECT 1 FROM ai_turns t WHERE t.id = ai_step_outputs.turn_id AND t.state IN ('running','stopping'))"
            ))
            .order_by_asc(O::TurnId).order_by_asc(O::ItemId)
            .all(&s.db).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                json!({
                    "turn_id": Id::from(row.turn_id),
                    "item_id": row.item_id,
                    "text": row.body,
                    "truncated": row.truncated,
                    "updated_at": row.updated_at,
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str, state: &str) -> Event {
        serde_json::from_value(json!({
            "type":"tool","item_id":id,"name":"commandExecution","state":state
        }))
        .unwrap()
    }

    #[test]
    fn an_ended_command_makes_room_but_stays_closed() {
        let mut live = Live::default();
        for id in 0..MAX_ITEMS {
            live.observe(&tool(&id.to_string(), "running"));
        }
        live.observe(&tool("ninth", "running"));
        assert_eq!(live.commands.get("ninth"), None);
        live.observe(&tool("0", "finished"));
        live.observe(&tool("ninth", "running"));
        assert_eq!(live.commands.get("ninth"), Some(&true));
        assert_eq!(live.commands.len(), MAX_ITEMS);
        assert_eq!(live.commands.get("0"), None);
    }
}
