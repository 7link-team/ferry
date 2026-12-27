use super::*;
use crate::entities::{
    ai_chat_messages as chat, ai_chat_thread_items as links, ai_chat_threads as rooms,
};
use sea_orm::{
    DbBackend,
    sea_query::{Expr, Query as SqlQuery},
};

const ROWS: usize = 5000;
const BYTES: usize = 8 * 1024 * 1024;
const HITS: usize = 30;
const BATCH: usize = 128;
const QUERY: usize = 200;

// Both /earlier and search need only the thread links for the returned messages.
pub(super) async fn attach_threads(
    conn: &impl ConnectionTrait,
    room: i64,
    rows: &mut [Value],
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let id = |row: &Value| row["id"].as_str()?.parse::<i64>().ok();
    let threads: HashMap<i64, i64> = links::Entity::find()
        .filter(links::Column::MessageId.is_in(rows.iter().filter_map(id)))
        .filter(
            links::Column::ThreadId.in_subquery(
                SqlQuery::select()
                    .column(rooms::Column::Id)
                    .from(rooms::Entity)
                    .and_where(rooms::Column::ConversationId.eq(room))
                    .to_owned(),
            ),
        )
        .all(conn)
        .await?
        .into_iter()
        .map(|link| (link.message_id, link.thread_id))
        .collect();
    for row in rows {
        if let Some(thread) = id(row).and_then(|key| threads.get(&key)) {
            row["thread_id"] = json!(Id::from(*thread));
        }
    }
    Ok(())
}

fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|ch| if ch == 'ς' { 'σ' } else { ch })
        .collect()
}

// Lowercasing can expand a scalar. Map both ends back to the original before
// taking context or computing the browser's UTF-16 selection.
fn snippet<'a>(text: &'a str, needle: &str) -> Option<(&'a str, usize, usize)> {
    let offset = fold(text).find(needle)?;
    let mut bytes = 0;
    let mut start = None;
    for (at, ch) in text.char_indices() {
        bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if bytes > offset {
            start.get_or_insert(at);
        }
        if bytes >= offset + needle.len() {
            let start = start?;
            let end = at + ch.len_utf8();
            let matched = &text[start..end];
            let context = 160usize.saturating_sub(matched.chars().count());
            let left = text[..start]
                .char_indices()
                .rev()
                .nth(context / 2)
                .map_or(0, |(i, c)| i + c.len_utf8());
            let prefix = &text[left..start];
            let right = text[end..]
                .char_indices()
                .nth(context - prefix.chars().count())
                .map_or(text.len(), |(i, _)| end + i);
            return Some((
                &text[left..right],
                prefix.encode_utf16().count(),
                matched.encode_utf16().count(),
            ));
        }
    }
    None
}

pub(super) async fn page(
    conn: &impl ConnectionTrait,
    room: i64,
    query: SearchQuery,
) -> Result<Value> {
    let q = query.q.trim();
    if !(1..=QUERY).contains(&q.chars().count()) {
        return Err(invalid());
    }
    let needle = fold(q);
    let mut before = i64::MAX;
    let mut offset = 0usize;
    if let Some(cursor) = query.before.filter(|value| !value.is_empty()) {
        let (anchor, skip) = cursor.split_once(':').unwrap_or((&cursor, "0"));
        before = anchor.parse::<i64>().map_err(|_| invalid())?;
        offset = skip.parse::<u32>().map_err(|_| invalid())? as usize;
        if before <= 0 {
            return Err(invalid());
        }
        if offset > 0 {
            before = before.checked_add(1).ok_or_else(invalid)?;
        }
    }
    let visible = || {
        chat::Entity::find()
            .filter(chat::Column::ConversationId.eq(room))
            .filter(chat::Column::RetractedAt.is_null())
    };
    let size = match conn.get_database_backend() {
        DbBackend::Sqlite => "length(CAST(prompt AS BLOB))",
        DbBackend::Postgres => "CAST(OCTET_LENGTH(prompt) AS BIGINT)",
        _ => "CAST(OCTET_LENGTH(prompt) AS SIGNED)",
    };
    let mut items = Vec::new();
    let mut remaining = BYTES;
    let mut count = 0;
    let mut next = None;
    // No transaction or streaming cursor: release the connection between small
    // reads, in particular before doing any localization and string matching.
    'scan: while count < ROWS && remaining > 0 && items.len() < HITS {
        let limit = BATCH.min(ROWS - count);
        let sizes: Vec<(i64, i64)> = visible()
            .select_only()
            .column(chat::Column::Id)
            .column_as(Expr::cust(size), "bytes")
            .filter(chat::Column::Id.lt(before))
            .order_by_desc(chat::Column::Id)
            .limit(limit as u64)
            .into_tuple()
            .all(conn)
            .await?;
        if sizes.is_empty() {
            break;
        }
        if sizes[0].0 != before - 1 {
            offset = 0;
        }
        let chunk = sizes[0].1 as usize > BYTES;
        if chunk && remaining < BYTES {
            break;
        }
        let mut ids = Vec::new();
        let mut budget = remaining;
        for &(id, bytes) in &sizes {
            if chunk {
                ids.push(id);
                break;
            }
            if bytes as usize > budget {
                break;
            }
            budget -= bytes as usize;
            ids.push(id);
        }
        if ids.is_empty() {
            break;
        }
        let rows = visible()
            .select_only()
            .columns([
                chat::Column::Id,
                chat::Column::Role,
                chat::Column::SenderName,
                chat::Column::CreatedAt,
            ])
            .filter(chat::Column::Id.is_in(ids))
            .order_by_desc(chat::Column::Id);
        // A single oversized message resumes in character units. Overlap by
        // the maximum query width so a literal spanning chunks is still found.
        const CHARS: usize = BYTES / 4;
        let rows = if chunk {
            rows.column_as(
                Expr::cust(format!("substr(prompt, {}, {CHARS})", offset + 1)),
                "prompt",
            )
        } else {
            rows.column(chat::Column::Prompt)
        };
        let batch: Vec<(i64, String, String, i64, String)> = rows.into_tuple().all(conn).await?;
        if batch.is_empty() {
            before = sizes[0].0;
            continue;
        }
        for (id, role, sender, created_at, prompt) in batch {
            if prompt.len() > remaining {
                break 'scan;
            }
            remaining -= prompt.len();
            count += 1;
            before = id;
            let text = if role == "notice" {
                crate::i18n::render_stored(crate::i18n::current_locale(), &prompt)
            } else {
                prompt
            };
            if let Some((snippet, start, length)) = snippet(&text, &needle) {
                items.push(json!({"id":Id::from(id),"role":role,"sender_name":sender,"created_at":created_at,"snippet":snippet,"start":start,"length":length}));
                if items.len() == HITS {
                    break 'scan;
                }
            } else if chunk && text.chars().count() == CHARS {
                next = Some(format!("{id}:{}", offset + CHARS - QUERY));
                break 'scan;
            }
            offset = 0;
        }
        if chunk {
            break;
        }
    }
    if next.is_none()
        && visible()
            .select_only()
            .column(chat::Column::Id)
            .filter(chat::Column::Id.lt(before))
            .order_by_desc(chat::Column::Id)
            .into_tuple::<i64>()
            .one(conn)
            .await?
            .is_some()
    {
        next = Some(before.to_string());
    }
    attach_threads(conn, room, &mut items).await?;
    Ok(json!({"items": items, "complete": next.is_none(), "next": next}))
}
