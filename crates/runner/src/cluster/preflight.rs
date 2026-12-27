use super::node::Arguments;
use anyhow::{Context, ensure};
use std::{collections::BTreeSet, net::IpAddr, time::Duration};

pub(super) async fn check_docker() -> anyhow::Result<()> {
    let info = super::host::docker(&["info", "--format", "{{json .}}"], Duration::from_secs(15))
        .await
        .context("请先启动本机 Docker Engine")?;
    docker_platform(&serde_json::from_str(&info)?)
}

fn docker_platform(info: &serde_json::Value) -> anyhow::Result<()> {
    let security = info["SecurityOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str());
    ensure!(
        !security
            .into_iter()
            .any(|option| option.contains("name=rootless")),
        "{}",
        super::i18n::text("clusterRootless")
    );
    let operating_system = info["OperatingSystem"].as_str().unwrap_or_default();
    ensure!(
        !operating_system.to_lowercase().contains("docker desktop"),
        "{}",
        super::i18n::text("clusterDockerDesktop")
    );
    Ok(())
}

pub(super) fn detect_addresses(arguments: &mut Arguments) -> anyhow::Result<()> {
    if arguments.addresses().next().is_some() {
        return Ok(());
    }
    let candidates = local_ip_address::list_afinet_netifas().context("无法读取网卡地址")?;
    let (address, private) = choose_address(candidates)?;
    if private {
        arguments.private_ip.push(address);
    } else {
        arguments.public_ip.push(address);
    }
    Ok(())
}

fn choose_address(
    candidates: impl IntoIterator<Item = (String, IpAddr)>,
) -> anyhow::Result<(IpAddr, bool)> {
    let usable = candidates
        .into_iter()
        .filter_map(|(interface, ip)| {
            if interface.starts_with("docker")
                || interface.starts_with("br-")
                || interface.starts_with("veth")
            {
                return None;
            }
            let rank = match ip {
                IpAddr::V4(ip)
                    if ip.is_loopback()
                        || ip.is_link_local()
                        || ip.is_unspecified()
                        || ip.is_multicast()
                        || ip.is_broadcast() =>
                {
                    return None;
                }
                IpAddr::V4(ip) if ip.is_private() => 0,
                IpAddr::V6(ip)
                    if ip.is_loopback()
                        || ip.is_unicast_link_local()
                        || ip.is_unspecified()
                        || ip.is_multicast()
                        || ip.to_ipv4_mapped().is_some() =>
                {
                    return None;
                }
                IpAddr::V6(ip) if ip.is_unique_local() => 1,
                IpAddr::V4(_) => 2,
                IpAddr::V6(_) => 3,
            };
            Some((rank, ip))
        })
        .collect::<BTreeSet<_>>();
    let (rank, address) = *usable
        .first()
        .context("找不到可用地址，请指定 --private-ip 或 --public-ip")?;
    let best: Vec<_> = usable
        .iter()
        .take_while(|(other, _)| *other == rank)
        .map(|(_, ip)| ip.to_string())
        .collect();
    ensure!(
        best.len() == 1,
        "无法自动选择地址（{}），请指定 --private-ip 或 --public-ip",
        best.join(", ")
    );
    Ok((address, rank < 2))
}

#[cfg(target_os = "linux")]
pub(super) fn port_process(port: u16) -> Option<String> {
    let mut inodes = BTreeSet::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(rows) = std::fs::read_to_string(table) else {
            continue;
        };
        for row in rows.lines().skip(1) {
            let columns: Vec<_> = row.split_whitespace().collect();
            if columns.len() < 10 || columns[3] != "0A" {
                continue;
            }
            let local_port = columns[1]
                .rsplit_once(':')
                .and_then(|(_, hex)| u16::from_str_radix(hex, 16).ok());
            if local_port == Some(port) {
                inodes.insert(format!("socket:[{}]", columns[9]));
            }
        }
    }
    if inodes.is_empty() {
        return None;
    }
    for process in std::fs::read_dir("/proc").ok()?.flatten() {
        let pid = process.file_name();
        if !pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        if files
            .flatten()
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .any(|path| inodes.contains(path.to_string_lossy().as_ref()))
        {
            let name = std::fs::read_to_string(process.path().join("comm")).unwrap_or_default();
            return Some(format!("{} (PID {})", name.trim(), pid.to_string_lossy()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_prefer_private_interfaces_and_reject_equally_ranked_options() {
        let address = |name: &str, ip: &str| (name.to_owned(), ip.parse().unwrap());
        let first = address("eth0", "10.0.0.1");
        let docker = address("docker0", "172.17.0.1");
        let public = address("eth1", "198.51.100.1");
        assert_eq!(
            choose_address([docker, public, first.clone()]).unwrap(),
            (first.1, true)
        );
        let error = choose_address([first, address("eth2", "10.1.0.1")])
            .unwrap_err()
            .to_string();
        for option in ["10.0.0.1", "10.1.0.1", "--private-ip"] {
            assert!(error.contains(option));
        }
    }

    #[test]
    fn host_mode_requires_the_native_rootful_docker_engine() {
        use serde_json::json;
        assert!(docker_platform(&json!({"OperatingSystem": "Ubuntu"})).is_ok());
        assert!(
            docker_platform(&json!({"SecurityOptions": ["name=seccomp", "name=rootless"]}))
                .is_err()
        );
        assert!(docker_platform(&json!({"OperatingSystem": "Docker Desktop"})).is_err());
    }
}
