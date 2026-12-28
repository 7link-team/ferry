use super::*;
use crate::entities::{ai_chat_agents as agents, ai_chat_turns as links, ai_native_goals as goals};
use ferry_protocol::agent::NativeGoal;
use sea_orm::{Set, sea_query::OnConflict};

fn rows(c: &conversations::Model) -> sea_orm::Select<goals::Entity> {
    goals::Entity::find()
        .filter(goals::Column::WorkspaceId.eq(c.workspace_id))
        .filter(goals::Column::ConversationId.eq(c.id))
}

async fn agent_id(conn: &impl ConnectionTrait, turn: &turns::Model) -> Result<i64> {
    Ok(links::Entity::find_by_id(turn.id)
        .filter(links::Column::ConversationId.eq(turn.conversation_id))
        .one(conn)
        .await?
        .map_or(0, |link| link.chat_agent_id))
}

pub(super) async fn record(
    conn: &impl ConnectionTrait,
    c: &mut conversations::Model,
    turn: &turns::Model,
    thread: &str,
    goal: Option<&NativeGoal>,
) -> Result<()> {
    if thread.is_empty()
        || thread.len() > 256
        || thread != turn.candidate_session
        || goal.is_some_and(|goal| !goal.valid())
    {
        return Ok(());
    }
    let agent = agent_id(conn, turn).await?;
    let existing = rows(c)
        .filter(goals::Column::ChatAgentId.eq(agent))
        .one(conn)
        .await?;
    if let Some(goal) = goal {
        let encoded = serde_json::to_string(goal).map_err(|_| invalid())?;
        if existing.as_ref().is_some_and(|row| {
            row.native_session_id == thread && row.goal == encoded && row.turn_id == turn.id
        }) {
            return Ok(());
        }
        goals::Entity::insert(goals::ActiveModel {
            workspace_id: Set(c.workspace_id),
            conversation_id: Set(c.id),
            chat_agent_id: Set(agent),
            turn_id: Set(turn.id),
            native_session_id: Set(thread.to_owned()),
            goal: Set(encoded),
        })
        .on_conflict(
            OnConflict::columns([
                goals::Column::WorkspaceId,
                goals::Column::ConversationId,
                goals::Column::ChatAgentId,
            ])
            .update_columns([
                goals::Column::TurnId,
                goals::Column::NativeSessionId,
                goals::Column::Goal,
            ])
            .to_owned(),
        )
        .exec_without_returning(conn)
        .await?;
    } else if let Some(row) = existing.filter(|row| row.native_session_id == thread) {
        goals::Entity::delete_by_id((row.workspace_id, row.conversation_id, row.chat_agent_id))
            .exec(conn)
            .await?;
    } else {
        return Ok(());
    }
    c.version = c.version.checked_add(1).ok_or_else(invalid)?;
    Ok(())
}

/// A replacement native session must not inherit a different thread's goal.
pub(super) async fn bind(
    conn: &impl ConnectionTrait,
    c: &mut conversations::Model,
    turn: &turns::Model,
    thread: &str,
) -> Result<()> {
    let agent = agent_id(conn, turn).await?;
    let deleted = goals::Entity::delete_many()
        .filter(goals::Column::WorkspaceId.eq(c.workspace_id))
        .filter(goals::Column::ConversationId.eq(c.id))
        .filter(goals::Column::ChatAgentId.eq(agent))
        .filter(goals::Column::NativeSessionId.ne(thread))
        .exec(conn)
        .await?;
    if deleted.rows_affected > 0 {
        c.version = c.version.checked_add(1).ok_or_else(invalid)?;
    }
    Ok(())
}

pub(super) async fn detail(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    agents: &[agents::Model],
    value: &mut Value,
) -> Result<()> {
    for row in rows(c).all(conn).await? {
        let bound = if row.chat_agent_id == 0 {
            &c.native_session_id
        } else if let Some(agent) = agents
            .iter()
            .find(|agent| agent.id == row.chat_agent_id && agent.state == "active")
        {
            &agent.native_session_id
        } else {
            continue;
        };
        let active = if bound == &row.native_session_id {
            true
        } else {
            turns::Entity::find_by_id(row.turn_id)
                .filter(turns::Column::WorkspaceId.eq(c.workspace_id))
                .filter(turns::Column::ConversationId.eq(c.id))
                .filter(turns::Column::State.is_in(super::runs::ACTIVE.iter().copied()))
                .one(conn)
                .await?
                .is_some_and(|turn| turn.candidate_session == row.native_session_id)
        };
        if !active {
            continue;
        }
        let Ok(goal) = serde_json::from_str::<NativeGoal>(&row.goal) else {
            continue;
        };
        if !goal.valid() {
            continue;
        }
        if row.chat_agent_id == 0 {
            value["native_goal"] = json!(goal);
        } else if let Some(entry) = value["agents"].as_array_mut().and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry["room_agent_id"] == json!(Id::from(row.chat_agent_id)))
        }) {
            entry["native_goal"] = json!(goal);
        }
    }
    Ok(())
}

pub(super) async fn delete(conn: &impl ConnectionTrait, c: &conversations::Model) -> Result<()> {
    goals::Entity::delete_many()
        .filter(goals::Column::WorkspaceId.eq(c.workspace_id))
        .filter(goals::Column::ConversationId.eq(c.id))
        .exec(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferry_protocol::agent::NativeGoalStatus;

    #[tokio::test]
    async fn native_goal_projection_is_scoped_to_the_selected_thread() {
        let (_dir, s, room) = super::super::tests::seeded().await;
        let id = super::super::tests::sent(&s, room, "goal-projection").await;
        let (mut turn, mut conversation, _) = run::claim(&s, id).await.unwrap().unwrap();
        turn.candidate_session = "first-thread".into();
        conversation.native_session_id = "first-thread".into();
        let goal = NativeGoal {
            objective: "Verify release receipts".into(),
            status: NativeGoalStatus::Active,
            tokens_used: 10,
            token_budget: Some(20),
            time_used_seconds: 2,
        };
        let revision = conversation.version;
        record(&s.db, &mut conversation, &turn, "foreign", Some(&goal))
            .await
            .unwrap();
        assert_eq!(conversation.version, revision);
        record(&s.db, &mut conversation, &turn, "first-thread", Some(&goal))
            .await
            .unwrap();
        assert_eq!(conversation.version, revision + 1);
        record(&s.db, &mut conversation, &turn, "first-thread", Some(&goal))
            .await
            .unwrap();
        assert_eq!(conversation.version, revision + 1);
        let mut value = json!({});
        detail(&s.db, &conversation, &[], &mut value).await.unwrap();
        assert_eq!(value["native_goal"], json!(goal));

        record(&s.db, &mut conversation, &turn, "first-thread", None)
            .await
            .unwrap();
        let mut value = json!({});
        detail(&s.db, &conversation, &[], &mut value).await.unwrap();
        assert_eq!(value, json!({}));

        record(&s.db, &mut conversation, &turn, "first-thread", Some(&goal))
            .await
            .unwrap();
        bind(&s.db, &mut conversation, &turn, "second-thread")
            .await
            .unwrap();
        assert!(rows(&conversation).one(&s.db).await.unwrap().is_none());
    }
}
