//! Where each database comes from. Providers move files, so every public feed
//! has more than one address; the updater takes the first that delivers a
//! database passing its checks.
use super::{Configuration, resolve::Kind};
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Archive {
    Raw,
    Gzip,
    TarGzip,
    Zip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Url(String),
    /// Looks through a GitHub repository for the database, wherever it is now.
    Repository {
        listing: String,
        files: String,
        /// Part of the file name, e.g. `v4`.
        part: &'static str,
    },
}

#[derive(Clone, Debug)]
pub struct Feed {
    /// Names the feed's files; unique per feed.
    pub name: &'static str,
    pub kind: Kind,
    pub archive: Archive,
    pub extension: &'static str,
    pub sources: Vec<Source>,
    pub login: Option<(String, String)>,
    /// Addresses a good file locates, most of them at least.
    pub probes: &'static [&'static str],
    /// Asks with HEAD first where downloads are counted.
    pub head_first: bool,
    /// Downloads only after a scheduled release, where the quota is small.
    pub scheduled: bool,
}

const V4: &[&str] = &[
    "8.8.8.8",
    "1.1.1.1",
    "114.114.114.114",
    "60.48.10.10",
    "1.80.1.1",
];
const V6: &[&str] = &[
    "2001:4860:4860::8888",
    "2400:3200::1",
    "2606:4700:4700::1111",
];
const IP2REGION: &str = "lionsoul2014/ip2region";

/// The feeds this configuration can use. `mirror` returns an operator's own
/// address for a feed, which then replaces the public ones.
pub fn feeds(
    config: &Configuration,
    now: DateTime<Utc>,
    mirror: impl Fn(&str) -> Option<String>,
) -> Vec<Feed> {
    let url = |address: &str| Source::Url(address.to_owned());
    let mut feeds = Vec::new();
    if let Some(login) = config.maxmind() {
        feeds.push(Feed {
            name: "geolite2",
            kind: Kind::GeoLite2,
            archive: Archive::TarGzip,
            extension: "mmdb",
            sources: vec![url(
                "https://download.maxmind.com/geoip/databases/GeoLite2-City/download?suffix=tar.gz",
            )],
            login: Some(login),
            probes: V4,
            head_first: true,
            scheduled: false,
        });
    }
    // The new month's file may not be out yet; then last month's is current.
    let last_month = now - Duration::days(i64::from(now.day()));
    let month = |at: DateTime<Utc>| {
        Source::Url(format!(
            "https://download.db-ip.com/free/dbip-city-lite-{}.mmdb.gz",
            at.format("%Y-%m")
        ))
    };
    feeds.push(Feed {
        name: "dbip",
        kind: Kind::Dbip,
        archive: Archive::Gzip,
        extension: "mmdb",
        sources: vec![
            month(now),
            month(last_month),
            url("https://cdn.jsdelivr.net/npm/dbip-city-lite/dbip-city-lite.mmdb.gz"),
            url("https://unpkg.com/dbip-city-lite/dbip-city-lite.mmdb.gz"),
        ],
        login: None,
        probes: V4,
        head_first: false,
        scheduled: false,
    });
    if !config.ip2location_token.is_empty() {
        let token = percent_encoding::utf8_percent_encode(
            &config.ip2location_token,
            percent_encoding::NON_ALPHANUMERIC,
        );
        feeds.push(Feed {
            name: "ip2location",
            kind: Kind::Ip2Location,
            archive: Archive::Zip,
            extension: "bin",
            sources: vec![Source::Url(format!(
                "https://www.ip2location.com/download?token={token}&file=DB11LITEBINIPV6"
            ))],
            login: None,
            probes: V4,
            head_first: false,
            scheduled: true,
        });
    }
    for (name, part, probes) in [("ip2region-v4", "v4", V4), ("ip2region-v6", "v6", V6)] {
        // HEAD follows a renamed default branch.
        let mut sources = vec![Source::Url(format!(
            "https://raw.githubusercontent.com/{IP2REGION}/HEAD/data/ip2region_{part}.xdb"
        ))];
        // The mirror refuses files as large as the IPv6 one.
        if part == "v4" {
            sources.push(Source::Url(format!(
                "https://cdn.jsdelivr.net/gh/{IP2REGION}/data/ip2region_{part}.xdb"
            )));
        }
        sources.push(Source::Repository {
            listing: format!("https://api.github.com/repos/{IP2REGION}/git/trees/HEAD?recursive=1"),
            files: format!("https://raw.githubusercontent.com/{IP2REGION}/HEAD/"),
            part,
        });
        feeds.push(Feed {
            name,
            kind: Kind::Ip2Region,
            archive: Archive::Raw,
            extension: "xdb",
            sources,
            login: None,
            probes,
            head_first: false,
            scheduled: false,
        });
    }
    for feed in &mut feeds {
        if let Some(address) = mirror(feed.name) {
            feed.sources = vec![Source::Url(address)];
            // The provider's credentials are not for someone else's server.
            feed.login = None;
        }
    }
    feeds
}

/// `FERRY_GEOIP_URL_DBIP`, `FERRY_GEOIP_URL_IP2REGION_V4`, ...
pub fn mirror(feed: &str) -> Option<String> {
    let name = feed.to_ascii_uppercase().replace('-', "_");
    std::env::var(format!("FERRY_GEOIP_URL_{name}"))
        .ok()
        .filter(|address| !address.trim().is_empty())
}

/// Finds the database in a GitHub tree listing by name, in any directory.
pub fn find_file(listing: &serde_json::Value, part: &str) -> Option<String> {
    listing["tree"]
        .as_array()?
        .iter()
        .filter(|item| item["type"] == "blob")
        .filter_map(|item| item["path"].as_str())
        .filter(|path| {
            let name = path.rsplit('/').next().unwrap_or_default().to_lowercase();
            name.ends_with(".xdb") && name.contains(part)
        })
        .min_by_key(|path| path.len())
        .map(str::to_owned)
}

/// Whether a release (the 1st and 15th, 01:15 UTC with an hour's allowance)
/// came out after `updated`.
pub fn released_since(updated: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let last_month = now - Duration::days(i64::from(now.day()));
    [(now, 15), (now, 1), (last_month, 15)]
        .into_iter()
        .filter_map(|(month, day)| {
            Utc.with_ymd_and_hms(month.year(), month.month(), day, 1, 15, 0)
                .single()
        })
        .find(|release| *release <= now)
        .is_none_or(|release| updated < release)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn feeds_need_no_account_and_credentials_add_more() {
        let now = at("2027-01-31T00:00:00Z");
        let names = |config: &Configuration| -> Vec<&str> {
            feeds(config, now, |_| None)
                .iter()
                .map(|feed| feed.name)
                .collect()
        };
        let mut config = Configuration::default();
        assert_eq!(names(&config), ["dbip", "ip2region-v4", "ip2region-v6"]);
        config.maxmind_account = "42".into();
        assert_eq!(names(&config).len(), 3, "an account without its key");
        config.maxmind_key = "key".into();
        config.ip2location_token = "to&ken".into();
        assert_eq!(
            names(&config),
            [
                "geolite2",
                "dbip",
                "ip2location",
                "ip2region-v4",
                "ip2region-v6"
            ]
        );
        let all = feeds(&config, now, |_| None);
        assert!(
            matches!(&all[2].sources[0], Source::Url(url) if url.contains("token=to%26ken&file="))
        );
        assert!(matches!(&all[1].sources[0], Source::Url(url) if url.contains("2027-01")));
        assert!(matches!(&all[1].sources[1], Source::Url(url) if url.contains("2026-12")));

        let own = feeds(&config, now, |name| {
            (name == "geolite2").then(|| "https://mirror.example/a".into())
        });
        assert_eq!(
            own[0].sources,
            [Source::Url("https://mirror.example/a".into())]
        );
        assert_eq!(own[0].login, None);
        assert!(own[1].sources.len() > 1);
    }

    #[test]
    fn a_moved_database_is_found_by_name() {
        let listing = json!({"tree":[
            {"path":"data","type":"tree"},
            {"path":"docs/ip2region_v4.xdb.md","type":"blob"},
            {"path":"assets/db/2027/IP2Region_IPv4.xdb","type":"blob"},
            {"path":"assets/db/2027/ip2region_v6.xdb","type":"blob"}]});
        assert_eq!(
            find_file(&listing, "v4").unwrap(),
            "assets/db/2027/IP2Region_IPv4.xdb"
        );
        assert_eq!(
            find_file(&listing, "v6").unwrap(),
            "assets/db/2027/ip2region_v6.xdb"
        );
        assert_eq!(find_file(&json!({"message":"rate limited"}), "v4"), None);
    }

    #[test]
    fn scheduled_feeds_wait_for_the_next_release() {
        for (updated, now, want) in [
            ("2026-12-02T00:00:00Z", "2026-12-14T00:00:00Z", false),
            ("2026-12-02T00:00:00Z", "2026-12-15T01:00:00Z", false),
            ("2026-12-02T00:00:00Z", "2026-12-15T02:00:00Z", true),
            ("2026-12-20T00:00:00Z", "2027-01-01T00:30:00Z", false),
            ("2026-12-20T00:00:00Z", "2027-01-01T02:00:00Z", true),
            ("2026-12-14T00:00:00Z", "2027-01-01T00:30:00Z", true),
        ] {
            assert_eq!(released_since(at(updated), at(now)), want, "{now}");
        }
    }
}
