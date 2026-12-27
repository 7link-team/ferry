use super::{Action, Answer, Health, Journal, MemberRole, Store, ask, runtime};
use ferry_protocol::cluster::{
    members::{BackupStatus, Member},
    replica::Status,
    verdict::{Condition, Facts, Level, Verdict, current_database_copy, evaluate},
};
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) fn show_status(dir: &Path, json: bool) -> anyhow::Result<()> {
    let runtime = runtime()?;
    let live = runtime.block_on(ask(dir, &Action::Status));
    let stored = Store::load(dir);
    let installed = !matches!(&stored, Ok(None));
    let stored = stored.ok().flatten().map(|store| store.get());
    let mut answer = match live {
        Ok(answer) => answer,
        Err(error) => {
            let journal = if json {
                let journal = Journal::load(dir)?;
                eprintln!("{error:#}；以下是最后保存的状态，未检查就绪情况");
                journal
            } else {
                Journal::load(dir).ok().flatten()
            };
            Answer {
                status: journal
                    .map(|journal| journal.status(&Default::default()))
                    .unwrap_or_default(),
                node: None,
                problem: None,
                token: None,
            }
        }
    };
    #[cfg(target_os = "linux")]
    let backup = stored
        .as_ref()
        .filter(|node| node.role == MemberRole::Database)
        .and_then(|_| super::super::backup::status(dir).ok());
    #[cfg(not(target_os = "linux"))]
    let backup: Option<serde_json::Value> = None;
    if json {
        let problem = answer.problem.take();
        let mut output = serde_json::to_value(&answer)?;
        if let Some(backup) = backup {
            if backup["outside_machine"] != true {
                eprintln!("{}", super::recovery::message("runner.backupNoExternal"));
            }
            if backup["test_restore_overdue"] == true {
                eprintln!("{}", super::recovery::message("runner.backupDrillOverdue"));
            }
            output["backup"] = backup;
        }
        println!("{}", serde_json::to_string_pretty(&output)?);
        if let Some(problem) = problem {
            anyhow::bail!(problem);
        }
    } else {
        let live = answer.node.as_ref();
        let members = live
            .map(|node| node.members.as_slice())
            .or_else(|| stored.as_ref().map(|node| node.members.active.as_slice()))
            .unwrap_or_default();
        let paths_known =
            members.len() <= 1 || members.iter().any(|member| !member.paths.is_empty());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let reports_current = live.is_some_and(|node| node.membership == Health::Ready);
        let fresh =
            reports_current && !members.is_empty() && members.iter().all(|member| member.online);
        let measured_files = live
            .filter(|_| reports_current)
            .and_then(|node| node.files.as_ref())
            .filter(|files| files["importing"].as_bool() == Some(false))
            .and_then(|files| files["missing"].as_u64());
        let primary = members
            .iter()
            .find(|member| member.role == MemberRole::Database);
        let copies = live
            .map(|node| node.replicas.as_slice())
            .unwrap_or_default();
        let mut facts = Facts {
            all_members_online: fresh.then_some(true),
            database_copies_current: if members.len() == 1 && primary.is_some() {
                Some(false)
            } else if reports_current
                && primary.is_some_and(|member| member.online)
                && (!copies.is_empty()
                    || live.is_some_and(|node| primary.is_some_and(|m| m.id == node.id)))
            {
                current_database_copy(copies.iter(), |id| {
                    members.iter().any(|m| m.id == id && m.online)
                })
            } else {
                None
            },
            files_without_copies: measured_files,
            links_ready: (paths_known && fresh).then(|| {
                members.iter().all(|member| {
                    members
                        .iter()
                        .filter(|peer| peer.id != member.id)
                        .all(|peer| {
                            member
                                .paths
                                .iter()
                                .any(|path| path.to == peer.id && path.error.is_none())
                        })
                })
            }),
            entry_redundant: (members.len() == 1).then_some(false).or_else(|| {
                reports_current
                    .then(|| {
                        runtime.block_on(entry_redundant(
                            stored
                                .as_ref()
                                .and_then(|node| node.arguments.domain.as_deref()),
                            members,
                        ))
                    })
                    .flatten()
            }),
            ..Facts::default()
        };
        let backup = backup.and_then(|mut value| {
            value["configured_s3"] = false.into();
            serde_json::from_value::<BackupStatus>(value).ok()
        });
        if let Some(backup) = &backup {
            facts.record_backup(backup, now);
        }
        let verdict = evaluate(&facts);
        let chinese = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|value| !value.is_empty())
            .is_some_and(|value| value.to_ascii_lowercase().starts_with("zh"));
        print!(
            "{}",
            summary(
                &verdict,
                members,
                copies,
                reports_current,
                installed,
                chinese
            )
        );
    }
    Ok(())
}

async fn entry_redundant(domain: Option<&str>, members: &[Member]) -> Option<bool> {
    let Some(domain) = domain else {
        return Some(false);
    };
    let addresses: BTreeSet<_> = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((domain, 443)),
    )
    .await
    .ok()?
    .ok()?
    .map(|address| address.ip())
    .collect();
    Some(
        members
            .iter()
            .filter(|member| {
                member.online
                    && member
                        .place
                        .addresses()
                        .any(|address| addresses.contains(&address.ip()))
            })
            .count()
            >= 2,
    )
}

fn summary(
    verdict: &Verdict,
    members: &[Member],
    copies: &[Status],
    live: bool,
    installed: bool,
    chinese: bool,
) -> String {
    use std::fmt::Write;
    let text = |english, chinese_text| if chinese { chinese_text } else { english };
    let title = match verdict.level {
        Level::Green => text("Ferry can recover automatically.", "Ferry 可以自动恢复。"),
        Level::Amber => text(
            "Ferry can stop after a failure. Recovery requires action.",
            "机器故障时 Ferry 可能停止，需要人工恢复。",
        ),
        Level::Red => text(
            "A machine failure can cause data loss.",
            "机器故障可能丢失数据。",
        ),
        Level::Grey => text(
            "Cannot confirm what would survive a failure.",
            "无法判断机器故障后能保留哪些数据。",
        ),
    };
    let mut output = format!("{title}\n");
    for member in members {
        let state = if !live {
            text("last known member", "最后记录的成员")
        } else if member.online {
            text("online", "在线")
        } else {
            text("offline", "离线")
        };
        let role = if member.role == MemberRole::Database {
            text(" · database", " · 数据库")
        } else {
            ""
        };
        let _ = write!(output, "  {} [{}] · {state}{role}", member.name, member.id);
        if let Some(copy) = copies.iter().find(|copy| copy.member == member.id) {
            let _ = write!(output, " · {}", text("database copy", "数据库副本"));
            if let Some(seconds) = copy.lag_seconds {
                let _ = write!(output, " · {} {seconds:.1} s", text("lag", "延迟"));
            }
        }
        output.push('\n');
    }
    for condition in &verdict.conditions {
        let description = match condition {
            Condition::Members => text("Some machines have not reported.", "有机器未报告。"),
            Condition::Database => text(
                "No confirmed current database copy.",
                "未确认有最新数据库副本。",
            ),
            Condition::Files => text(
                "File copies are missing or unconfirmed.",
                "文件副本不足或未确认。",
            ),
            Condition::Links => text(
                "Connections between machines are not all confirmed.",
                "机器之间的连接未全部确认。",
            ),
            Condition::Entry => text(
                "Two web entry addresses are not confirmed.",
                "未确认有两个网页入口。",
            ),
            Condition::Switch => text("Database switching is unavailable.", "当前不能切换数据库。"),
            Condition::AutomaticSwitch => text(
                "Database switching requires an administrator.",
                "需要管理员手动切换。",
            ),
            Condition::Backup => text(
                "No confirmed backup from the last 24 hours.",
                "未确认过去 24 小时有备份。",
            ),
            Condition::BackupPlace => text(
                "No confirmed backup outside the database machine.",
                "未确认有异机备份。",
            ),
            Condition::TestRestore => {
                text("No recent successful test restore.", "近期没有成功试恢复。")
            }
        };
        let _ = writeln!(output, "  {description}");
    }
    let next = if !installed {
        "ferry cluster start"
    } else if !live || verdict.level == Level::Grey {
        text(
            "run ferry cluster status --json for the saved state, or check another machine.",
            "运行 ferry cluster status --json 查看已保存的状态，或检查另一台机器。",
        )
    } else if verdict.level == Level::Red && !verdict.conditions.contains(&Condition::BackupPlace) {
        text(
            "open Ferry system → Machines and check the missing copies.",
            "打开 Ferry 系统 → 机器，检查缺少的副本。",
        )
    } else if verdict.level == Level::Red {
        "ferry cluster backup"
    } else {
        text("open Ferry system → Overview.", "打开 Ferry 系统 → 概览。")
    };
    let _ = writeln!(output, "{} {next}", text("Next:", "下一步："));
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_output_uses_the_requested_language_and_ends_with_a_next_step() {
        let verdict = evaluate(&Facts::default());
        let english = summary(&verdict, &[], &[], false, true, false);
        assert!(
            english
                .lines()
                .last()
                .unwrap()
                .starts_with("Next: run ferry cluster status --json")
        );
        let chinese = summary(&verdict, &[], &[], false, false, true);
        assert_eq!(chinese.lines().last(), Some("下一步： ferry cluster start"));
    }
}
