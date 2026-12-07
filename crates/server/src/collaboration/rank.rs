//! Board order inside a status column: base62 fractional keys (ASCII order is
//! numeric order), never ending in '0', so a new key always fits between two
//! neighbours until it grows past `MAX_LEN`; then the column is renumbered.
use super::model::Status;
use crate::{entities::work_items as items, error::Result, snowflake::Id};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr,
};

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
pub const MAX_LEN: usize = 32;

fn value(c: u8) -> u32 {
    DIGITS.iter().position(|d| *d == c).unwrap_or(0) as u32
}

fn digits(key: &str) -> Vec<u32> {
    let mut out: Vec<u32> = key.bytes().map(value).collect();
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

fn text(values: &[u32]) -> String {
    values.iter().map(|v| DIGITS[*v as usize] as char).collect()
}

/// A key strictly between `a` and `b` (`""` = before everything, `None` =
/// after everything). Requires `a < b`.
pub fn between(a: &str, b: Option<&str>) -> String {
    text(&midpoint(&digits(a), b.map(digits).as_deref()))
}

fn midpoint(a: &[u32], b: Option<&[u32]>) -> Vec<u32> {
    if let Some(b) = b {
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(0) == b[n] {
            n += 1;
        }
        if n > 0 {
            let mut out = b[..n].to_vec();
            out.extend(midpoint(a.get(n..).unwrap_or(&[]), Some(&b[n..])));
            return out;
        }
    }
    let da = a.first().copied().unwrap_or(0);
    let db = b.and_then(|b| b.first().copied()).unwrap_or(62);
    if db - da > 1 {
        return vec![(da + db) / 2];
    }
    if let Some(b) = b
        && b.len() > 1
    {
        return vec![b[0]];
    }
    let mut out = vec![da];
    out.extend(midpoint(a.get(1..).unwrap_or(&[]), None));
    out
}

/// `count` evenly spaced keys, in order.
pub fn spaced(count: usize) -> Vec<String> {
    let mut width = 1;
    while 62u64.pow(width) <= (count as u64 + 1) * 2 {
        width += 1;
    }
    let span = 62u64.pow(width);
    (1..=count as u64)
        .map(|i| {
            let mut n = i * span / (count as u64 + 1);
            let mut out = vec![0u32; width as usize];
            for slot in out.iter_mut().rev() {
                *slot = (n % 62) as u32;
                n /= 62;
            }
            while out.last() == Some(&0) {
                out.pop();
            }
            text(&out)
        })
        .collect()
}

pub(crate) fn column(workspace_id: Id, status: Status) -> sea_orm::Select<items::Entity> {
    super::api::live(workspace_id)
        .filter(items::Column::Status.eq(status.as_str()))
        .order_by_asc(items::Column::Rank)
        .order_by_asc(items::Column::Id)
}

/// Renumber a column evenly (keeping its order) and return the rows as saved.
pub(crate) async fn renumber(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    status: Status,
) -> Result<Vec<items::Model>> {
    let mut rows = column(workspace_id, status).all(conn).await?;
    let keys = spaced(rows.len());
    for (row, key) in rows.iter_mut().zip(keys) {
        items::Entity::update_many()
            .col_expr(items::Column::Rank, Expr::value(key.clone()))
            .filter(items::Column::Id.eq(row.id))
            .exec(conn)
            .await?;
        row.rank = key;
    }
    Ok(rows)
}

/// A key after the last card of a column.
pub(crate) async fn append(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    status: Status,
) -> Result<String> {
    let last = super::api::live(workspace_id)
        .filter(items::Column::Status.eq(status.as_str()))
        .order_by_desc(items::Column::Rank)
        .one(conn)
        .await?;
    let key = between(last.as_ref().map_or("", |r| r.rank.as_str()), None);
    if key.len() <= MAX_LEN {
        return Ok(key);
    }
    let rows = renumber(conn, workspace_id, status).await?;
    Ok(between(rows.last().map_or("", |r| r.rank.as_str()), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_fall_strictly_between_neighbours() {
        let first = between("", None);
        let after = between(&first, None);
        let before = between("", Some(&first));
        assert!(before < first && first < after, "{before} {first} {after}");
        let mut low = first.clone();
        let high = after.clone();
        for _ in 0..50 {
            let mid = between(&low, Some(&high));
            assert!(low < mid && mid < high, "{low} {mid} {high}");
            assert!(!mid.ends_with('0'));
            low = mid;
        }
        assert_eq!(between("1", Some("2")), "1V");
        assert_eq!(between("1", Some("12")), "11");
    }

    #[test]
    fn spaced_keys_are_ordered_and_trimmed() {
        for count in [0, 1, 2, 61, 62, 500, 5000] {
            let keys = spaced(count);
            assert_eq!(keys.len(), count);
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "{count}");
            assert!(keys.iter().all(|k| !k.is_empty() && !k.ends_with('0')));
        }
    }
}
