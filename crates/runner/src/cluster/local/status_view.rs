use super::super::failover::route::Route;
use super::{Action, Answer, Health, Journal, MemberRole, Store, ask, runtime};
use ferry_protocol::cluster::{
    members::{BackupStatus, Member},
    replica::Status,
    verdict::{
        CERTIFICATE_WARNING_MS, Condition, ElectionReading, Facts, Level, Switching, Verdict,
        current_database_copy, evaluate,
    },
};
use serde_json::{Value, json};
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
    let live = answer.node.as_ref();
    let members = live
        .map(|node| node.members.as_slice())
        .or_else(|| stored.as_ref().map(|node| node.members.active.as_slice()))
        .unwrap_or_default();
    let route: Option<Route> = std::fs::read(dir.join("sockets/database-route.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let protected = route
        .as_ref()
        .is_some_and(|route| route.protected || route.requires_lease)
        || stored.as_ref().is_some_and(|node| {
            node.protection_intent
                || node
                    .protected_record
                    .as_ref()
                    .is_some_and(|record| record.requires_lease())
        });
    let primary = if protected {
        if let Some(route) = route
            .as_ref()
            .filter(|route| route.protected || route.requires_lease)
        {
            route.primary.clone()
        } else {
            stored
                .as_ref()
                .and_then(|node| node.protected_record.as_ref())
                .and_then(|record| record.active_copy())
                .map(|copy| copy.member_id.to_string())
        }
    } else {
        members
            .iter()
            .find(|member| member.role == MemberRole::Database)
            .map(|member| member.id.as_str())
            .or_else(|| {
                stored
                    .as_ref()
                    .filter(|node| node.role == MemberRole::Database)
                    .map(|node| node.id.as_str())
            })
            .map(str::to_owned)
    };
    let primary = primary.as_deref();
    #[cfg(target_os = "linux")]
    let upgrade = match super::super::upgrade::status(dir) {
        Ok(upgrade) => upgrade,
        Err(error) => {
            eprintln!("{error:#}");
            None
        }
    };
    #[cfg(not(target_os = "linux"))]
    let upgrade: Option<Value> = None;
    #[cfg(target_os = "linux")]
    let (isolating, restore_pending, upgrade_locked) = (
        super::super::backup::isolating(dir)?,
        super::super::backup::pending_restore(dir)?,
        super::super::upgrade::locked(dir),
    );
    #[cfg(not(target_os = "linux"))]
    let (isolating, restore_pending, upgrade_locked) = (false, false, false);
    let isolated = isolating || live.is_some_and(|node| node.restoring);
    let maintenance = route.as_ref().is_some_and(|route| route.maintenance) || upgrade_locked;
    #[cfg(target_os = "linux")]
    let backup = stored
        .as_ref()
        .filter(|node| primary == Some(node.id.as_str()))
        .and_then(|_| super::super::backup::status(dir).ok());
    #[cfg(not(target_os = "linux"))]
    let backup: Option<serde_json::Value> = None;
    let paths_known = members.len() <= 1 || members.iter().any(|member| !member.paths.is_empty());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let reports_current = live.is_some_and(|node| node.membership == Health::Ready);
    let fresh =
        reports_current && !members.is_empty() && members.iter().all(|member| member.online);
    let measured_files = live
        .filter(|_| reports_current)
        .and_then(|node| node.files.as_ref())
        .filter(|files| files["importing"].as_bool() == Some(false))
        .and_then(|files| files["missing"].as_u64());
    let stale = protected
        && !live.zip(route.as_ref()).is_some_and(|(node, route)| {
            route.generation.is_some() && node.replica_epoch == Some(route.epoch)
        });
    let election = live
        .and_then(|node| node.failover.as_ref())
        .and_then(|status| serde_json::to_value(status).ok())
        .and_then(|status| serde_json::from_value::<ElectionReading>(status).ok());
    let reachable = route
        .as_ref()
        .zip(election.as_ref())
        .zip(primary)
        .is_some_and(|((route, election), primary)| {
            election.confirms(route.epoch, primary)
                && reports_current
                && members
                    .iter()
                    .any(|member| member.id == primary && member.online)
        });
    let suspended = stale || maintenance || isolated || restore_pending;
    let copies = live
        .filter(|_| !suspended)
        .map(|node| node.replicas.as_slice())
        .unwrap_or_default();
    let current_replicas =
        if members.len() == 1 && primary.is_some() && reports_current && !protected {
            Some(false)
        } else if reports_current
            && !suspended
            && members
                .iter()
                .any(|member| Some(member.id.as_str()) == primary && member.online)
            && (!copies.is_empty() || live.is_some_and(|node| primary == Some(node.id.as_str())))
        {
            current_database_copy(
                copies.iter().filter(|copy| {
                    !protected
                        || route.as_ref().is_some_and(|route| {
                            primary != Some(copy.member.as_str())
                                && route.listed.contains(&copy.member)
                        })
                }),
                |id| {
                    members
                        .iter()
                        .any(|member| member.id == id && member.online)
                },
            )
        } else {
            None
        };
    let mut facts = Facts {
        all_members_online: fresh.then_some(true),
        database_copies_current: current_replicas,
        switching: Switching::from_protection(protected, reachable, current_replicas),
        suspended,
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
            (reports_current && !suspended)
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
    if let Some(backup) = backup.as_ref().and_then(|value| {
        let mut value = value.clone();
        value["configured_s3"] = false.into();
        serde_json::from_value::<BackupStatus>(value).ok()
    }) {
        facts.record_backup(&backup, now.as_secs());
    }
    let verdict = evaluate(&facts);
    let certificate_expiry = live
        .map(|node| node.valid_until)
        .or_else(|| stored.as_ref().map(|node| node.certificates.valid_until));
    let certificate_warning = certificate_expiry.is_some_and(|until| {
        until.saturating_sub(i64::try_from(now.as_millis()).unwrap_or(i64::MAX))
            <= CERTIFICATE_WARNING_MS
    });
    let recovery_url = stored
        .as_ref()
        .and_then(|node| {
            // The original domain can still point to the old installation.
            node.arguments
                .urls()
                .into_iter()
                .nth(usize::from(node.arguments.domain.is_some()))
        })
        .or_else(|| live.and_then(|node| node.urls.first().cloned()));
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
        output["verdict"] = serde_json::to_value(&verdict)?;
        output["switching"] = json!(facts.switching);
        output["active_primary"] = json!(primary);
        output["certificate_warning"] = json!(certificate_warning);
        if let Some(upgrade) = upgrade {
            output["upgrade"] = upgrade;
        }
        if isolated || restore_pending {
            output["restore_isolation"] = json!({
                "active": isolated, "pending": restore_pending,
                "release_path": isolated.then_some("/"), "recovery_url": recovery_url,
            });
        }
        println!("{}", serde_json::to_string_pretty(&output)?);
        if let Some(problem) = problem {
            anyhow::bail!(problem);
        }
    } else {
        let chinese = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|value| !value.is_empty())
            .is_some_and(|value| value.to_ascii_lowercase().starts_with("zh"));
        let text = |english, chinese_text| if chinese { chinese_text } else { english };
        #[cfg(target_os = "linux")]
        if let Some(upgrade) = &upgrade {
            super::super::upgrade::print_status_details(upgrade);
        }
        let next = if isolated {
            println!(
                "{}",
                text(
                    "The restored cluster is isolated.",
                    "恢复后的集群处于隔离状态。"
                )
            );
            let entry = recovery_url
                .as_deref()
                .unwrap_or(text("the restored cluster URL", "恢复后的集群网址"));
            Some(format!(
                "{} {entry} {}",
                text("open", "打开"),
                text(
                    "to sign in as a platform administrator. Confirm that the old installation, its Runners and SSH channels are off, select work to resume, then choose Release isolation.",
                    "并以平台管理员身份登录。确认旧集群及其 Runner 和 SSH 通道已关闭，选择要恢复的任务，然后解除隔离。",
                )
            ))
        } else if restore_pending {
            Some(
                text(
                    "run ferry cluster logs to check restore progress.",
                    "运行 ferry cluster logs 查看恢复进度。",
                )
                .to_owned(),
            )
        } else {
            upgrade
                .as_ref()
                .filter(|status| {
                    (status["outcome"].is_null() && status["open"] != true) || maintenance
                })
                .and_then(|status| status["next"].as_str())
                .filter(|next| !next.is_empty())
                .map(str::to_owned)
        };
        if certificate_warning {
            println!(
                "{}",
                text(
                    "The machine certificate expires within 30 days or has expired.",
                    "机器证书将在 30 天内到期或已经到期。",
                )
            );
        }
        print!(
            "{}",
            summary(
                &verdict,
                members,
                copies,
                primary,
                reports_current,
                installed,
                chinese,
                next.as_deref(),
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
    primary: Option<&str>,
    live: bool,
    installed: bool,
    chinese: bool,
    next: Option<&str>,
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
        let role = if Some(member.id.as_str()) == primary {
            text(" · primary database", " · 主数据库")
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
        if live && member.online && member.health.disk_warning() {
            let _ = write!(
                output,
                " · {}",
                text("disk below 15% free", "磁盘剩余空间低于 15%")
            );
        }
        if live && member.online && member.health.clock_skewed() {
            if let Some(offset) = member.health.clock_offset_ms {
                let _ = write!(
                    output,
                    " · {} {:.1} s",
                    text("clock offset", "时钟偏差"),
                    offset as f64 / 1_000.0
                );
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
            Condition::AutomaticSwitch if !verdict.conditions.contains(&Condition::Switch) => text(
                "An administrator can switch the primary database manually.",
                "管理员可以手动切换主数据库。",
            ),
            Condition::AutomaticSwitch => text(
                "Automatic database switching is unavailable.",
                "当前不能自动切换数据库。",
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
    let next = if let Some(next) = next {
        next
    } else if !installed {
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
        let english = summary(&verdict, &[], &[], None, false, true, false, None);
        assert!(
            english
                .lines()
                .last()
                .unwrap()
                .starts_with("Next: run ferry cluster status --json")
        );
        let chinese = summary(&verdict, &[], &[], None, false, false, true, None);
        assert_eq!(chinese.lines().last(), Some("下一步： ferry cluster start"));
    }
}
