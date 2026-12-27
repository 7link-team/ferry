use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(super) const TAKEOVER_WINDOW: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
pub(crate) struct Decision {
    pub(crate) protected: bool,
    #[serde(default)]
    pub(crate) requires_lease: bool,
    pub(crate) primary: Option<String>,
    pub(crate) generation: Option<String>,
    #[serde(default)]
    pub(crate) epoch: u64,
    #[serde(default)]
    pub(crate) listed: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub(crate) retired: Option<String>,
    #[serde(default)]
    pub(crate) maintenance: bool,
}

#[derive(Default)]
struct Observation {
    open: Option<(String, Instant)>,
}

impl Observation {
    fn observe(&mut self, decision: Option<&Decision>, now: Instant) {
        let Some(generation) = decision.and_then(|decision| decision.generation.as_ref()) else {
            self.open = None;
            return;
        };
        if self
            .open
            .as_ref()
            .is_none_or(|(prior, _)| prior != generation)
        {
            self.open = Some((generation.clone(), now));
        }
    }
}

pub(crate) struct DatabaseRoute {
    path: PathBuf,
    observed: Mutex<Observation>,
}

impl DatabaseRoute {
    pub(crate) fn new(directory: &Path) -> Arc<Self> {
        Arc::new(Self {
            path: directory.join("database-route.json"),
            observed: Mutex::default(),
        })
    }

    fn observe<T>(&self, read: impl FnOnce(Option<Decision>, &Observation) -> T) -> T {
        let mut observed = self
            .observed
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let decision = std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Decision>(&bytes).ok());
        observed.observe(decision.as_ref(), Instant::now());
        read(decision, &observed)
    }

    pub(crate) fn snapshot(&self) -> Option<Decision> {
        self.observe(|decision, _| decision)
    }

    pub(crate) fn decision(&self) -> Option<Decision> {
        self.observe(|decision, _| decision.filter(|value| value.generation.is_some()))
    }

    pub(crate) fn maintenance(&self) -> bool {
        self.observe(|decision, _| decision.is_some_and(|value| value.maintenance))
    }

    pub(crate) fn protected_or_unavailable(&self) -> bool {
        self.decision().is_none_or(|decision| decision.protected)
    }

    pub(super) fn opened_at(&self) -> Option<Instant> {
        self.observe(|_, observed| observed.open.as_ref().map(|(_, start)| *start))
    }

    pub(crate) fn may_reclaim(&self) -> bool {
        self.opened_at()
            .is_some_and(|opened| opened.elapsed() >= TAKEOVER_WINDOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(generation: Option<&str>) -> Decision {
        Decision {
            protected: true,
            requires_lease: true,
            primary: Some("2".into()),
            epoch: 0,
            listed: Default::default(),
            generation: generation.map(str::to_owned),
            retired: None,
            maintenance: false,
        }
    }

    #[test]
    fn every_reopen_restarts_the_window_even_on_the_same_primary() {
        let mut observed = Observation::default();
        let start = Instant::now();
        let first = decision(Some("first"));
        observed.observe(Some(&first), start);
        observed.observe(Some(&first), start + TAKEOVER_WINDOW);
        assert_eq!(observed.open.as_ref().unwrap().1, start);

        observed.observe(Some(&decision(None)), start + TAKEOVER_WINDOW);
        assert!(observed.open.is_none());
        let second = decision(Some("second"));
        observed.observe(Some(&second), start + TAKEOVER_WINDOW);
        assert_eq!(observed.open.as_ref().unwrap().1, start + TAKEOVER_WINDOW);

        let third = decision(Some("third"));
        observed.observe(Some(&third), start + 2 * TAKEOVER_WINDOW);
        assert_eq!(
            observed.open.as_ref().unwrap().1,
            start + 2 * TAKEOVER_WINDOW
        );
    }

    #[test]
    fn missing_and_closed_routes_are_neither_authority_nor_permission_to_reclaim() {
        let dir = tempfile::tempdir().unwrap();
        let route = DatabaseRoute::new(dir.path());
        assert!(route.protected_or_unavailable());
        assert!(!route.may_reclaim());
        std::fs::write(
            &route.path,
            br#"{"protected":false,"primary":"2","generation":null}"#,
        )
        .unwrap();
        assert!(route.decision().is_none());
        assert!(!route.may_reclaim());
        std::fs::write(
            &route.path,
            br#"{"protected":false,"primary":"2","generation":"first"}"#,
        )
        .unwrap();
        assert_eq!(route.decision().unwrap().primary.as_deref(), Some("2"));
        assert!(!route.protected_or_unavailable());
        assert!(!route.may_reclaim());
    }

    #[test]
    fn maintenance_fences_membership_even_when_the_database_route_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let route = DatabaseRoute::new(dir.path());
        std::fs::write(
            &route.path,
            br#"{"protected":true,"primary":"2","generation":null,"maintenance":true}"#,
        )
        .unwrap();
        assert!(route.maintenance());
        assert!(route.snapshot().unwrap().protected);
        assert!(route.decision().is_none());
    }
}
