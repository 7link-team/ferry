//! Shared release configuration for native clients.
use semver::Version;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Channel {
    pub repository: String,
    #[serde(default)]
    pub include_prereleases: bool,
    #[serde(default)]
    pub mobile: MobileChannel,
}
impl Channel {
    /// The channel a running build follows. A stable build is only offered
    /// stable releases, so a later prerelease never reaches it, unless the
    /// configuration opts in; a prerelease build keeps following prereleases.
    pub(crate) fn for_version(mut self, current: &Version) -> Self {
        self.include_prereleases |= !current.pre.is_empty();
        self
    }
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MobileChannel {
    pub package_name: String,
    pub ios_distribution_url: Option<String>,
}
#[derive(Deserialize)]
pub(crate) struct Release {
    pub tag_name: String,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
    #[serde(default)]
    pub body: Option<String>,
}
#[derive(Deserialize)]
pub(crate) struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub size: u64,
}
pub(crate) fn channel(app: &tauri::AppHandle) -> Result<Channel, String> {
    let channel: Channel = serde_json::from_value(
        app.config()
            .plugins
            .0
            .get("release")
            .cloned()
            .ok_or("未配置更新来源。")?,
    )
    .map_err(|_| "更新来源配置无效。")?;
    let parts: Vec<_> = channel.repository.split('/').collect();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
    {
        return Err("更新仓库配置无效。".into());
    }
    Ok(channel)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn channel(include_prereleases: bool) -> Channel {
        Channel {
            repository: "example/client".into(),
            include_prereleases,
            mobile: MobileChannel::default(),
        }
    }
    #[test]
    fn stable_builds_follow_stable_releases_and_prereleases_follow_prereleases() {
        let stable = Version::parse("1.0.0").unwrap();
        let alpha = Version::parse("0.18.0-alpha").unwrap();
        assert!(!channel(false).for_version(&stable).include_prereleases);
        assert!(channel(false).for_version(&alpha).include_prereleases);
        assert!(channel(true).for_version(&stable).include_prereleases);
    }
}
