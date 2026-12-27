//! Deployment-wide primary-store lookup. Only the authenticated relay may
//! install a resolver. An installed resolver must fail closed on disconnect.
use anyhow::{Result, ensure};
use std::{collections::HashSet, future::Future, pin::Pin, sync::OnceLock};
use uuid::Uuid;

pub(crate) type Lookup =
    for<'a> fn(&'a [Uuid]) -> Pin<Box<dyn Future<Output = Result<HashSet<Uuid>>> + Send + 'a>>;

static LOOKUP: OnceLock<Lookup> = OnceLock::new();

#[allow(dead_code)] // The authenticated relay is connected in package 9.
pub(crate) fn install(lookup: Lookup) -> Result<()> {
    LOOKUP
        .set(lookup)
        .map_err(|_| anyhow::anyhow!("terminal native lookup already installed"))
}

pub(crate) fn enabled() -> bool {
    LOOKUP.get().is_some()
}

pub(crate) async fn claimed(ids: impl IntoIterator<Item = Uuid>) -> Result<HashSet<Uuid>> {
    claimed_with(LOOKUP.get().copied(), ids).await
}

async fn claimed_with(
    lookup: Option<Lookup>,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashSet<Uuid>> {
    let Some(lookup) = lookup else {
        return Ok(HashSet::new());
    };
    let ids: Vec<_> = ids
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut result = HashSet::new();
    for batch in ids.chunks(200) {
        let found = lookup(batch)
            .await
            .map_err(|_| anyhow::anyhow!("agents.nativeSessionsIsolated"))?;
        ensure!(
            found.iter().all(|id| batch.contains(id)),
            "agents.nativeSessionsIsolated"
        );
        result.extend(found);
    }
    Ok(result)
}

pub(crate) async fn check_native_id(id: &str) -> Result<()> {
    if let Ok(id) = Uuid::parse_str(id) {
        ensure!(
            claimed([id]).await?.is_empty(),
            "agents.nativeSessionsIsolated"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_native_claims_fail_closed_and_are_batched() {
        fn lookup(
            ids: &[Uuid],
        ) -> Pin<Box<dyn Future<Output = Result<HashSet<Uuid>>> + Send + '_>> {
            Box::pin(async {
                assert!(ids.len() <= 200);
                Ok(ids.iter().copied().collect())
            })
        }
        fn offline(_: &[Uuid]) -> Pin<Box<dyn Future<Output = Result<HashSet<Uuid>>> + Send + '_>> {
            Box::pin(async { anyhow::bail!("offline") })
        }
        let ids: Vec<_> = (1..=205).map(Uuid::from_u128).collect();
        assert_eq!(
            claimed_with(Some(lookup), ids.iter().copied())
                .await
                .unwrap()
                .len(),
            205
        );
        assert!(claimed_with(Some(offline), ids).await.is_err());
        assert!(check_native_id("legacy-id").await.is_ok());
        assert!(crate::session::terminal::refuse().is_err());
    }
}
