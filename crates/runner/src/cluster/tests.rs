use super::{
    Cluster,
    executor::Executor,
    fixture::{Fake, grown, plan},
    host::Host,
    journal::{Journal, Volume},
};
use ferry_protocol::cluster::{Phase, Plan, Ready, Status};
use std::{future::Future, path::Path, time::Duration};

const TICK: Duration = Duration::from_millis(1);
const DB: &str = "ferry-cluster-db";
const FERRY: &str = "ferry-cluster-ferry";
const ENTRY: &str = "ferry-cluster-entry";

/// One process: runs `work` beside the executor. `None` if it was stopped.
async fn life<T, W: Future<Output = T>>(
    host: &Fake,
    dir: &Path,
    work: impl FnOnce(Cluster) -> W,
) -> Option<T> {
    let (cluster, inbox) = Cluster::new(true);
    let executor = Executor::new(dir.into(), host.clone(), cluster.shared.clone(), TICK);
    let stopped = async {
        while !host.with(|world| world.stopped) {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = executor.run(inbox) => panic!("the executor must not end"),
        _ = stopped => None,
        result = work(cluster) => Some(result),
    }
}

/// Hands over a plan and waits for the outcome, including the clean-up.
async fn submit(cluster: Cluster, plan: Plan) -> Status {
    let answer = cluster.plan(plan).await;
    if answer.refused.is_some() {
        return answer;
    }
    cluster.settled().await;
    cluster.status().await.0
}

struct Lab {
    dir: tempfile::TempDir,
    host: Fake,
}

impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let host = Fake::new(dir.path().into());
        Self { dir, host }
    }

    async fn submit(&self, plan: Plan) -> Status {
        self.life(|cluster| submit(cluster, plan)).await
    }

    async fn life<T, W: Future<Output = T>>(&self, work: impl FnOnce(Cluster) -> W) -> T {
        life(&self.host, self.dir.path(), work).await.unwrap()
    }

    /// A host that has completed `plan(1)`.
    async fn deployed() -> Self {
        let lab = Self::new();
        let status = lab.submit(plan(1)).await;
        assert_eq!(status.phase, Some(Phase::Committed), "{status:?}");
        lab
    }

    fn generations(&self) -> Vec<(String, u64, bool)> {
        self.host.with(|world| {
            let found = world.generations();
            found
                .into_iter()
                .map(|(n, g, r)| (n.into(), g, r))
                .collect()
        })
    }

    fn runs(&self, db: u64, ferry: u64, entry: u64) {
        let expected = [(DB, db), (ENTRY, entry), (FERRY, ferry)];
        let expected: Vec<_> = expected.map(|(n, g)| (n.to_owned(), g, true)).into();
        assert_eq!(self.generations(), expected);
    }
}

/// Stops the process before and after every single use of the host while
/// `target` is carried out, and once more while the next process continues.
/// The journal is only ever written between two such uses, so this includes a
/// stop after every write of it (`first_deployment` lists them).
async fn sweep<W: Future<Output = Lab>>(
    start: impl Fn() -> W,
    target: Plan,
    broken: Option<(&'static str, u64)>,
    check: impl Fn(&Lab, Status),
) -> usize {
    for stop in 0.. {
        let lab = start().await;
        lab.host.with(|world| world.broken = broken);
        for stop in [stop, stop % 23] {
            let calls = lab.host.calls();
            lab.host
                .with(|world| world.stop_at = Some(2 * calls + stop));
            let result = life(&lab.host, lab.dir.path(), |cluster| {
                submit(cluster, target.clone())
            })
            .await;
            lab.host.with(|world| {
                world.stopped = false;
                world.stop_at = None;
            });
            if let Some(status) = result
                && stop > 22
            {
                check(&lab, status);
                return stop;
            }
        }
        let status = lab.submit(target.clone()).await;
        check(&lab, status);
        lab.host.with(|world| {
            let mut created = world.created_volumes.clone();
            created.sort();
            created.dedup();
            assert_eq!(created.len(), world.created_volumes.len(), "stop {stop}");
        });
    }
    unreachable!()
}

#[tokio::test]
async fn first_deployment_converges_from_every_stop() {
    let lab = Lab::deployed().await;
    lab.runs(1, 1, 1);
    use Volume::{Creating, Established};
    let volumes = |list: &[(&str, Volume)]| -> Vec<(String, Volume)> {
        list.iter()
            .map(|(name, state)| ((*name).into(), *state))
            .collect()
    };
    let (data, db) = ("data-1", "db-1");
    lab.host.with(|world| {
        assert_eq!(
            world.journals,
            [
                ("Applying".into(), volumes(&[])),
                ("Applying".into(), volumes(&[(data, Creating)])),
                ("Applying".into(), volumes(&[(data, Established)])),
                (
                    "Applying".into(),
                    volumes(&[(data, Established), (db, Creating)])
                ),
                (
                    "Applying".into(),
                    volumes(&[(data, Established), (db, Established)])
                ),
                (
                    "Committed".into(),
                    volumes(&[(data, Established), (db, Established)])
                ),
            ],
            "every journal write is followed by a use of the host"
        );
    });
    let points = sweep(
        || async { Lab::new() },
        plan(1),
        None,
        |lab, status| {
            assert_eq!(status.phase, Some(Phase::Committed), "{status:?}");
            assert!(status.roles.iter().all(|role| role.ready), "{status:?}");
            lab.runs(1, 1, 1);
        },
    )
    .await;
    assert!(points > 60, "{points}");
}

#[tokio::test]
async fn a_changed_plan_converges_from_every_stop_and_leaves_unchanged_roles_alone() {
    sweep(Lab::deployed, grown(plan(2)), None, |lab, status| {
        assert_eq!(status.phase, Some(Phase::Committed), "{status:?}");
        lab.runs(2, 2, 1);
        lab.host.with(|world| {
            let lb: Vec<_> = world.actions.iter().filter(|a| a.contains(ENTRY)).collect();
            assert_eq!(
                lb,
                ["create ferry-cluster-entry 1", "start ferry-cluster-entry"]
            );
            assert_eq!(world.created_volumes.len(), 3);
            assert!(world.volumes.contains_key("db-1"), "the old volume stays");
            assert_eq!(world.files.len(), 3, "{:?}", world.files);
        });
    })
    .await;
}

#[tokio::test]
async fn an_unready_role_takes_every_role_back_from_every_stop() {
    let mut target = grown(plan(2));
    target.ready_timeout_seconds = 1;
    sweep(Lab::deployed, target, Some(("ferry", 2)), |lab, status| {
        assert_eq!(status.phase, Some(Phase::Failed), "{status:?}");
        assert_eq!(status.committed_generation, Some(1));
        assert!(status.error.unwrap().contains("ferry："));
        assert!(
            status
                .roles
                .iter()
                .all(|role| role.ready && role.generation == 1)
        );
        lab.runs(1, 1, 1);
        lab.host.with(|world| {
            let created = world
                .actions
                .iter()
                .filter(|a| *a == "create ferry-cluster-ferry 1");
            assert_eq!(
                created.count(),
                1,
                "the old container came back, not a new one"
            );
        });
    })
    .await;
}

#[tokio::test]
async fn a_cutover_with_revoked_credentials_only_resumes_forward() {
    let lab = Lab::deployed().await;
    let mut target = grown(plan(2));
    target.ready_timeout_seconds = 1;
    let host = lab.host.clone();
    host.with(|world| world.broken = Some(("ferry", 2)));
    lab.life(|cluster| async move {
        cluster.submit_plan(target, false).await;
        cluster.settled().await;
        let (status, _) = cluster.status().await;
        assert_eq!(status.phase, Some(Phase::Failed));
        assert_eq!(status.committed_generation, None);
        assert!(cluster.rollback().await.1.is_err());

        host.with(|world| world.broken = None);
        cluster.resume().await.1.unwrap();
        cluster.settled().await;
        let (status, _) = cluster.status().await;
        assert_eq!(status.committed_generation, Some(2));
    })
    .await;
}

#[tokio::test]
async fn a_failed_first_deployment_is_left_in_place_and_can_be_resumed() {
    let lab = Lab::new();
    lab.host.with(|world| world.broken = Some(("entry", 1)));
    let status = lab.submit(plan(1)).await;
    assert_eq!(status.phase, Some(Phase::Failed));
    assert_eq!(status.committed_generation, None);
    lab.runs(1, 1, 1);
    let host = lab.host.clone();
    lab.life(|cluster| async move {
        let (_, refused) = cluster.rollback().await;
        assert!(refused.unwrap_err().contains("首次部署"));
        host.with(|world| world.broken = None);
        cluster.resume().await.1.unwrap();
        cluster.settled().await;
        assert_eq!(cluster.status().await.0.phase, Some(Phase::Committed));
        assert!(cluster.resume().await.1.is_err(), "nothing left to resume");
        assert!(cluster.rollback().await.1.is_err(), "completed plans stay");
    })
    .await;
    lab.host
        .with(|world| assert_eq!(world.created_volumes.len(), 2));
}

#[tokio::test]
async fn launcher_restart_resumes_the_committed_server_only_with_its_volume() {
    let lab = Lab::deployed().await;
    lab.host.stop(FERRY).await.unwrap();
    lab.life(|cluster| async move {
        let (status, result) = cluster.status().await;
        result.unwrap();
        assert_eq!(status.phase, Some(Phase::Committed));
        assert!(
            status
                .roles
                .iter()
                .any(|role| role.name == "ferry" && role.ready)
        );
    })
    .await;
    lab.runs(1, 1, 1);

    lab.host.stop(FERRY).await.unwrap();
    lab.host.with(|world| {
        world.volumes.remove("data-1").unwrap();
    });
    lab.life(|cluster| async move {
        let (status, result) = cluster.status().await;
        result.unwrap();
        assert_eq!(status.phase, Some(Phase::Committed));
        assert!(
            status
                .roles
                .iter()
                .any(|role| role.name == "ferry" && !role.ready)
        );
    })
    .await;
    lab.host.with(|world| {
        assert!(!world.volumes.contains_key("data-1"));
        assert!(world.generations().contains(&(FERRY, 1, false)));
    });
}

#[tokio::test]
async fn a_missing_volume_stops_everything_and_is_not_replaced() {
    for volume in ["db-1", "data-1"] {
        let lab = Lab::deployed().await;
        let actions = lab.host.with(|world| {
            world.volumes.remove(volume).unwrap();
            world.actions.len()
        });
        let status = lab.submit(grown(plan(2))).await;
        assert_eq!(status.phase, Some(Phase::Failed));
        assert!(status.error.unwrap().contains(&format!("{volume} 已丢失")));
        lab.host.with(|world| {
            assert_eq!(world.actions.len(), actions, "{:?}", world.actions);
            assert!(!world.volumes.contains_key(volume));
        });
    }
}

#[tokio::test]
async fn a_volume_lost_while_returning_is_not_replaced_either() {
    let lab = Lab::deployed().await;
    let mut target = grown(plan(2));
    target.ready_timeout_seconds = 1;
    lab.host.with(|world| world.broken = Some(("ferry", 2)));
    // Run until the journal says that the host is returning.
    life(&lab.host, lab.dir.path(), |cluster| async move {
        cluster.plan(target).await;
        let mut view = cluster.shared.view.subscribe();
        let returning = |view: &super::View| view.status.phase == Some(Phase::Reverting);
        view.wait_for(returning).await.unwrap();
    })
    .await
    .unwrap();
    let actions = lab.host.with(|world| {
        world.volumes.remove("data-1").unwrap();
        world.actions.len()
    });
    let status = lab
        .life(|cluster| async move {
            cluster.settled().await;
            cluster.status().await.0
        })
        .await;
    assert_eq!(status.phase, Some(Phase::Failed));
    assert!(status.error.unwrap().contains("data-1 已丢失"));
    lab.host.with(|world| {
        assert_eq!(world.actions.len(), actions, "{:?}", world.actions);
        let kept = format!("{FERRY}.previous");
        assert!(
            world.containers.contains_key(&kept),
            "still there to repair"
        );
    });
}

#[tokio::test]
async fn old_foreign_and_contradictory_plans_are_refused() {
    let lab = Lab::deployed().await;
    assert_eq!(lab.submit(plan(3)).await.phase, Some(Phase::Committed));
    let actions = lab.host.with(|world| world.actions.clone());
    let change = |change: fn(&mut Plan)| {
        let mut changed = plan(4);
        change(&mut changed);
        changed
    };
    for (refused, reason) in [
        (plan(2), "已有 3"),
        (change(|p| p.cluster_id = "c-2".into()), "另一个集群"),
        (grown(plan(3)), "已有 3"),
        (change(|p| p.roles[0].image = "x".into()), "digest"),
    ] {
        let (cluster_id, generation) = (refused.cluster_id.clone(), refused.generation);
        let status = lab.submit(refused).await;
        let refusal = status.refused.expect(reason);
        assert!(refusal.reason.contains(reason), "{}", refusal.reason);
        assert_eq!(
            (refusal.cluster_id, refusal.generation),
            (cluster_id, generation)
        );
        assert_eq!(
            (status.generation, status.phase),
            (3, Some(Phase::Committed))
        );
    }
    // Repeating the current plan reports, and changes nothing.
    let status = lab.submit(plan(3)).await;
    assert!(status.refused.is_none() && status.roles.iter().all(|role| role.ready));
    lab.host.with(|world| assert_eq!(world.actions, actions));
}

#[tokio::test]
async fn names_already_taken_are_refused() {
    let lab = Lab::new();
    lab.host
        .with(|world| world.volumes.insert("data-1".into(), None));
    let refusal = lab.submit(plan(1)).await.refused.unwrap();
    assert!(refusal.reason.contains("data-1"), "{}", refusal.reason);
    assert!(Journal::load(lab.dir.path()).unwrap().is_none());

    // Later on as well: this volume holds somebody's data.
    let lab = Lab::deployed().await;
    let owner = Some("c-1".into());
    lab.host
        .with(|world| world.volumes.insert("db-2".into(), owner));
    let status = lab.submit(grown(plan(2))).await;
    assert_eq!(status.phase, Some(Phase::Failed));
    assert!(status.error.unwrap().contains("未记录"));
    lab.runs(1, 1, 1);
}

#[tokio::test]
async fn docker_going_away_is_waited_for_and_a_failing_command_gives_up() {
    let lab = Lab::deployed().await;
    let host = lab.host.clone();
    let status = lab
        .life(|cluster| async move {
            let mut view = cluster.shared.view.subscribe();
            let answer = cluster.plan(grown(plan(2))).await;
            assert_eq!(answer.phase, Some(Phase::Applying));
            host.with(|world| world.offline = true);
            tokio::time::sleep(50 * TICK).await;
            assert!(view.borrow_and_update().busy(), "neither given up nor done");
            host.with(|world| world.offline = false);
            cluster.settled().await;
            cluster.status().await.0
        })
        .await;
    assert_eq!(status.phase, Some(Phase::Committed), "{status:?}");
    lab.runs(2, 2, 1);

    lab.host.with(|world| world.failures = 2);
    assert_eq!(lab.submit(plan(3)).await.phase, Some(Phase::Committed));
    lab.host.with(|world| world.failures = 3);
    let status = lab.submit(grown(plan(4))).await;
    assert_eq!(status.phase, Some(Phase::Failed));
    assert!(status.error.unwrap().contains("port is already allocated"));
    lab.runs(3, 3, 1);
}

#[tokio::test]
async fn a_local_rollback_interrupts_a_plan_and_others_are_refused_meanwhile() {
    let lab = Lab::deployed().await;
    lab.host.with(|world| world.broken = Some(("db", 2)));
    let mut target = grown(plan(2));
    target.ready_timeout_seconds = 3600;
    lab.life(|cluster| async move {
        cluster.plan(target.clone()).await;
        assert!(cluster.plan(plan(3)).await.refused.is_some(), "busy");
        assert!(cluster.plan(target).await.refused.is_none(), "same plan");
        assert!(cluster.resume().await.1.is_err());
        cluster.rollback().await.1.unwrap();
        cluster.settled().await;
        let status = cluster.status().await.0;
        assert_eq!(status.phase, Some(Phase::Failed));
        assert_eq!(status.error.as_deref(), Some("按要求退回"));
    })
    .await;
    lab.runs(1, 1, 1);
    // The request belonged to that plan only.
    assert_eq!(lab.submit(plan(4)).await.phase, Some(Phase::Committed));
}

#[tokio::test]
async fn only_judging_readiness_differently_keeps_the_container() {
    let lab = Lab::deployed().await;
    let mut judged = plan(2);
    judged.roles[0].ready = Ready::Tcp {
        address: "127.0.0.1:5432".parse().unwrap(),
    };
    let status = lab.submit(judged).await;
    assert_eq!(
        (status.generation, status.phase),
        (2, Some(Phase::Committed))
    );
    lab.runs(1, 1, 1);
}

#[tokio::test]
async fn roles_stop_in_reverse_order_and_dropped_ones_disappear() {
    let lab = Lab::deployed().await;
    let before = lab.host.with(|world| world.actions.len());
    let mut target = grown(plan(2));
    target.roles.pop();
    lab.submit(target).await;
    lab.host.with(|world| {
        let order: Vec<_> = world.actions[before..]
            .iter()
            .filter(|action| action.starts_with("st"))
            .collect();
        let expected = [
            "stop ferry-cluster-entry",
            "stop ferry-cluster-ferry",
            "stop ferry-cluster-db",
            "start ferry-cluster-db",
            "start ferry-cluster-ferry",
        ];
        assert_eq!(order, expected);
        assert_eq!(world.containers.len(), 2, "{:?}", world.containers);
    });

    // Also when the plan that had the role never completed.
    let lab = Lab::new();
    lab.host.with(|world| world.broken = Some(("entry", 1)));
    assert_eq!(lab.submit(plan(1)).await.phase, Some(Phase::Failed));
    let mut target = plan(2);
    target.roles.pop();
    assert_eq!(lab.submit(target).await.phase, Some(Phase::Committed));
    lab.host.with(|world| assert_eq!(world.containers.len(), 2));
}

#[tokio::test]
async fn an_unreadable_journal_is_not_taken_for_a_new_host() {
    let lab = Lab::new();
    std::fs::write(lab.dir.path().join("journal.json"), "{").unwrap();
    let (cluster, inbox) = Cluster::new(true);
    let shared = cluster.shared.clone();
    let executor = Executor::new(lab.dir.path().into(), lab.host.clone(), shared, TICK);
    tokio::spawn(executor.run(inbox));
    let status = cluster.plan(plan(1)).await;
    assert!(status.refused.unwrap().reason.contains("日志无法读取"));
    assert_eq!(lab.host.calls(), 0);
}

/// The control connection may end or be refused for good; the plan goes on.
#[tokio::test]
async fn a_plan_outlives_its_connection_and_a_rejection() {
    use ferry_protocol as wire;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let lab = Lab::new();
    lab.host.with(|world| world.broken = Some(("entry", 1)));
    let (cluster, inbox) = Cluster::new(true);
    let shared = cluster.shared.clone();
    let executor = Executor::new(lab.dir.path().into(), lab.host.clone(), shared, TICK);
    tokio::spawn(executor.run(inbox));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = crate::cli::Config {
        managed: false,
        installation_scope: None,
        confirmation: None,
        failed_version: None,
        failed_reason: None,
        server: format!("http://{}", listener.local_addr().unwrap()),
        token: Some("fixture-token".into()),
        state_dir: lab.dir.path().into(),
        terminal_conversations: false,
    };
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(crate::runtime::run_with_cluster(
        config,
        stopped,
        cluster.clone(),
    ));
    let accept = async || {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let hello = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(hello.contains(r#""supports_cluster":true"#), "{hello}");
        socket
    };
    let text = |frame: &wire::Control| Message::Text(serde_json::to_string(frame).unwrap().into());

    let mut socket = accept().await;
    let mut target = plan(1);
    target.ready_timeout_seconds = 3600;
    for frame in [
        wire::Control::Welcome {
            host_id: "1".into(),
            key: Some("fixture-key".into()),
            heartbeat_seconds: 20,
            metrics_seconds: 30,
        },
        wire::Control::ClusterPlan {
            plan: Box::new(target),
        },
    ] {
        socket.send(text(&frame)).await.unwrap();
    }
    let status = loop {
        let frame = socket.next().await.unwrap().unwrap().into_text().unwrap();
        if let wire::Report::ClusterStatus { status } = serde_json::from_str(&frame).unwrap() {
            break status;
        }
    };
    assert_eq!(
        (status.generation, status.phase),
        (1, Some(Phase::Applying))
    );
    drop(socket);

    let mut socket = accept().await;
    let reason = "unknown key".into();
    socket
        .send(text(&wire::Control::Rejected { reason }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!running.is_finished(), "the plan is not complete yet");
    lab.host.with(|world| world.broken = None);
    let ended = tokio::time::timeout(Duration::from_secs(10), running).await;
    assert!(
        ended
            .unwrap()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("unknown key")
    );
    assert_eq!(cluster.status().await.0.phase, Some(Phase::Committed));
    lab.runs(1, 1, 1);
}
