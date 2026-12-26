//! Chooses one place from what several databases answer for an address.
//!
//! The country with the highest summed trust wins. Among the databases that
//! agree on it, a place several of them name beats a place only one heavier
//! database names, and a country-only answer does not hide another's details.

/// A database family, which decides how far its answers are trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    GeoLite2,
    Dbip,
    Ip2Location,
    Ip2Region,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::GeoLite2 => "geolite2",
            Self::Dbip => "dbip",
            Self::Ip2Location => "ip2location",
            Self::Ip2Region => "ip2region",
        }
    }
    /// Published accuracy favours ip2region, then IP2Location, inside mainland
    /// China; elsewhere GeoLite2 is closest at city level, then DB-IP.
    fn weight(self, country: &str) -> i64 {
        match (country == "CN", self) {
            (true, Self::Ip2Region) => 6,
            (true, Self::Ip2Location) => 4,
            (true, Self::Dbip) => 3,
            (true, Self::GeoLite2) => 2,
            (false, Self::GeoLite2) => 5,
            (false, Self::Dbip) => 4,
            (false, Self::Ip2Location) => 3,
            (false, Self::Ip2Region) => 1,
        }
    }
}

/// One database's view of an address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub country: String,
    pub region: String,
    pub city: String,
    /// The database's own accuracy estimate; zero when unknown.
    pub radius_km: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Location {
    /// ISO 3166-1 alpha-2 code; the interface names it in the reader's language.
    pub country: String,
    pub region: String,
    pub city: String,
}

/// A city only one database names is hidden beyond this accuracy radius.
const WIDE_RADIUS_KM: u32 = 100;
/// Longest stored place name, in bytes.
const NAME_BYTES: usize = 128;

/// `name` tells two files of one family apart (ip2region has one per IP version).
pub struct Vote {
    pub name: &'static str,
    pub kind: Kind,
    pub answer: Answer,
}

pub fn choose(votes: &[Vote]) -> Option<Location> {
    let total = |country: &str| -> i64 {
        votes
            .iter()
            .filter(|vote| vote.answer.country == country)
            .map(|vote| vote.kind.weight(country))
            .sum()
    };
    // Strictly greater: a tie goes to the database listed first.
    let country = best(votes.iter().map(|vote| {
        let country = vote.answer.country.as_str();
        (total(country), country)
    }))?
    .to_owned();
    let mut agreeing: Vec<&Vote> = votes
        .iter()
        .filter(|vote| vote.answer.country == country)
        .collect();
    agreeing.sort_by_key(|vote| std::cmp::Reverse(vote.kind.weight(&country)));
    let agreement = |vote: &Vote, field: fn(&Answer) -> &str| -> i64 {
        agreeing
            .iter()
            .filter(|other| {
                other.name != vote.name && same(field(&vote.answer), field(&other.answer))
            })
            .count() as i64
    };
    let region = best(
        agreeing
            .iter()
            .filter(|vote| !vote.answer.region.is_empty())
            .map(|vote| {
                let agreed = agreement(vote, |answer| &answer.region);
                (
                    vote.kind.weight(&country) * 10 + agreed * 20,
                    vote.answer.region.as_str(),
                )
            }),
    )
    .unwrap_or_default();
    let city = best(agreeing.iter().filter_map(|vote| {
        let answer = &vote.answer;
        let elsewhere =
            !answer.region.is_empty() && !region.is_empty() && !same(&answer.region, region);
        if answer.city.is_empty() || elsewhere {
            return None;
        }
        let agreed = agreement(vote, |answer| &answer.city);
        if answer.radius_km > WIDE_RADIUS_KM && agreed == 0 {
            return None;
        }
        let detail = if answer.region.is_empty() { 0 } else { 10 };
        Some((
            vote.kind.weight(&country) * 10 + agreed * 30 + detail,
            answer.city.as_str(),
        ))
    }))
    .unwrap_or_default();
    Some(Location {
        region: region.to_owned(),
        city: city.to_owned(),
        country,
    })
}

/// The first item with the highest score.
fn best<'a>(items: impl Iterator<Item = (i64, &'a str)>) -> Option<&'a str> {
    items
        .fold(None, |best: Option<(i64, &str)>, item| match best {
            Some(best) if best.0 >= item.0 => Some(best),
            _ => Some(item),
        })
        .map(|(_, value)| value)
}

pub fn valid_country(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// Case, spacing, punctuation and detail in brackets do not tell places apart.
fn same(a: &str, b: &str) -> bool {
    !a.is_empty() && normalize(a) == normalize(b)
}

fn normalize(name: &str) -> String {
    let name = match name.find(['(', '（']) {
        Some(at) if at > 0 => &name[..at],
        _ => name,
    };
    let lower = name.to_lowercase();
    let mut name = lower.as_str();
    for suffix in [
        " city",
        " province",
        " state",
        "省",
        "市",
        "自治区",
        "特别行政区",
    ] {
        let trimmed = name.trim();
        name = trimmed.strip_suffix(suffix).unwrap_or(trimmed);
    }
    name.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Drops placeholders and bounds names. `None` without a usable country.
pub fn clean(answer: Answer) -> Option<Answer> {
    let fix = |value: String| -> String {
        let value = value.trim();
        if matches!(value, "-" | "0") || value.eq_ignore_ascii_case("unknown") {
            return String::new();
        }
        let mut end = value.len().min(NAME_BYTES);
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value[..end].to_owned()
    };
    let country = fix(answer.country).to_ascii_uppercase();
    valid_country(&country).then(|| Answer {
        country,
        region: fix(answer.region),
        city: fix(answer.city),
        radius_km: answer.radius_km,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    fn vote(name: &'static str, kind: Kind, place: [&str; 3], radius_km: u32) -> Vote {
        Vote {
            name,
            kind,
            answer: Answer {
                country: place[0].into(),
                region: place[1].into(),
                city: place[2].into(),
                radius_km,
            },
        }
    }

    #[test]
    fn the_best_supported_place_wins() {
        let v = |kind: Kind, place| vote(kind.name(), kind, place, 0);
        let kk = ["MY", "Sabah", "Kota Kinabalu"];
        let cases: Vec<(&str, Vec<Vote>, [&str; 3])> = vec![
            (
                "single",
                vec![v(Dbip, ["MY", "Penang", "Kepala Batas"])],
                ["MY", "Penang", "Kepala Batas"],
            ),
            (
                "a majority beats the heaviest single database",
                vec![
                    v(GeoLite2, ["SG", "", "Singapore"]),
                    v(Dbip, ["MY", "Johor", "Johor Bahru"]),
                    v(Ip2Location, ["MY", "Johor", "Johor Bahru"]),
                ],
                ["MY", "Johor", "Johor Bahru"],
            ),
            (
                "ip2region is trusted for mainland China",
                vec![
                    v(GeoLite2, ["HK", "", "Hong Kong"]),
                    v(Ip2Region, ["CN", "广东省", "深圳市"]),
                ],
                ["CN", "广东省", "深圳市"],
            ),
            (
                "ip2region is weak outside China",
                vec![
                    v(Ip2Region, ["US", "", ""]),
                    v(Dbip, ["CA", "Ontario", "Toronto"]),
                ],
                ["CA", "Ontario", "Toronto"],
            ),
            (
                "a tie goes to the first database",
                vec![
                    vote("a", Dbip, ["MY", "", ""], 0),
                    vote("b", Dbip, ["TH", "", ""], 0),
                ],
                ["MY", "", ""],
            ),
            (
                "a wide radius hides a city nobody else names",
                vec![
                    vote("geolite2", GeoLite2, kk, 200),
                    v(Dbip, ["MY", "Sabah", ""]),
                ],
                ["MY", "Sabah", ""],
            ),
            (
                "a wide radius keeps a city another database confirms",
                vec![vote("geolite2", GeoLite2, kk, 200), v(Dbip, kk)],
                kk,
            ),
            (
                "an agreed city beats a lone heavier answer",
                vec![
                    v(GeoLite2, ["MY", "Selangor", "Shah Alam"]),
                    v(Dbip, ["MY", "Kuala Lumpur", "Kuala Lumpur (Kampung Attap)"]),
                    v(Ip2Location, ["MY", "Kuala Lumpur", "Kuala Lumpur"]),
                ],
                ["MY", "Kuala Lumpur", "Kuala Lumpur (Kampung Attap)"],
            ),
            (
                "the heavier database wins when nobody agrees",
                vec![v(Dbip, ["MY", "Sabah", "Inanam"]), v(GeoLite2, kk)],
                kk,
            ),
            (
                "details from a lighter database fill a country-only answer",
                vec![
                    v(GeoLite2, ["MY", "", ""]),
                    v(Dbip, ["MY", "Kuala Lumpur", "Seputeh"]),
                ],
                ["MY", "Kuala Lumpur", "Seputeh"],
            ),
            (
                "a city outside the chosen region is dropped",
                vec![
                    v(GeoLite2, ["MY", "Sabah", ""]),
                    v(Ip2Location, ["MY", "Sabah", ""]),
                    v(Dbip, ["MY", "Sarawak", "Kuching"]),
                ],
                ["MY", "Sabah", ""],
            ),
        ];
        for (name, votes, want) in cases {
            let got = choose(&votes).unwrap();
            assert_eq!([&*got.country, &*got.region, &*got.city], want, "{name}");
        }
        assert_eq!(choose(&[]), None);
    }

    #[test]
    fn place_names_compare_loosely() {
        for (a, b) in [
            ("Kuala Lumpur", "kuala lumpur (Kampung Attap)"),
            ("广东省", "广东"),
            ("深圳市", "深圳"),
            ("Johor Bahru", "Johor-Bahru"),
        ] {
            assert!(same(a, b), "{a} = {b}");
        }
        for (a, b) in [("", ""), ("Johor", "Johor Bahru"), ("Penang", "Perak")] {
            assert!(!same(a, b), "{a} != {b}");
        }
    }

    #[test]
    fn placeholders_are_dropped_and_names_bounded() {
        let raw = |country: &str, region: &str, city: &str| Answer {
            country: country.into(),
            region: region.into(),
            city: city.into(),
            radius_km: 0,
        };
        assert_eq!(clean(raw("hk", "-", "0")), Some(raw("HK", "", "")));
        assert_eq!(clean(raw("Invalid IP address.", "x", "y")), None);
        assert_eq!(clean(raw("-", "x", "y")), None);
        let long = clean(raw("MY", &"省".repeat(100), "")).unwrap().region;
        assert_eq!(long, "省".repeat(42));
    }
}
