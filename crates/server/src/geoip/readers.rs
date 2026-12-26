//! Readers for the three offline database formats. Files are memory-mapped and
//! never trusted: every offset is checked, so a damaged file answers nothing.
use super::resolve::{Answer, Kind, clean, valid_country};
use memmap2::Mmap;
use std::{net::IpAddr, path::Path};

pub enum Database {
    Mmdb(maxminddb::Reader<Mmap>),
    Bin(Bin),
    Xdb(Xdb),
}

impl Database {
    pub fn open(kind: Kind, path: &Path) -> anyhow::Result<Self> {
        let file = std::fs::File::open(path)?;
        // SAFETY: the updater writes each download to a new name and never
        // changes or truncates a file after it was opened here.
        let map = unsafe { Mmap::map(&file)? };
        Ok(match kind {
            Kind::GeoLite2 | Kind::Dbip => Self::Mmdb(maxminddb::Reader::from_source(map)?),
            Kind::Ip2Location => Self::Bin(Bin::new(map)?),
            Kind::Ip2Region => Self::Xdb(Xdb::new(map)?),
        })
    }

    /// Release time stated in the file, in seconds; zero when it has none.
    pub fn built_at(&self) -> i64 {
        match self {
            Self::Mmdb(reader) => reader.metadata().build_epoch as i64,
            Self::Bin(reader) => {
                let [year, month, day] = [2, 3, 4].map(|at| u32::from(reader.map[at]));
                chrono::NaiveDate::from_ymd_opt(2000 + year as i32, month, day).map_or(0, |date| {
                    date.and_time(chrono::NaiveTime::MIN).and_utc().timestamp()
                })
            }
            Self::Xdb(reader) => u32_at(&reader.map, 4).unwrap_or_default() as i64,
        }
    }

    pub fn lookup(&self, ip: IpAddr) -> Option<Answer> {
        let ip = ip.to_canonical();
        clean(match self {
            Self::Mmdb(reader) => mmdb(reader, ip)?,
            Self::Bin(reader) => reader.lookup(ip)?,
            Self::Xdb(reader) => parse_region(&reader.lookup(ip)?)?,
        })
    }
}

fn mmdb(reader: &maxminddb::Reader<Mmap>, ip: IpAddr) -> Option<Answer> {
    use serde::Deserialize;
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Names<'a> {
        #[serde(borrow)]
        en: Option<&'a str>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Place<'a> {
        iso_code: Option<&'a str>,
        #[serde(borrow)]
        names: Names<'a>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Radius {
        accuracy_radius: Option<u16>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Record<'a> {
        #[serde(borrow)]
        country: Place<'a>,
        #[serde(borrow)]
        subdivisions: Vec<Place<'a>>,
        #[serde(borrow)]
        city: Place<'a>,
        location: Radius,
    }
    let record: Record = reader.lookup(ip).ok()?.decode().ok()??;
    let name = |place: Option<&Place>| {
        place
            .and_then(|place| place.names.en)
            .unwrap_or_default()
            .to_owned()
    };
    Some(Answer {
        country: record.country.iso_code.unwrap_or_default().to_owned(),
        region: name(record.subdivisions.first()),
        city: name(Some(&record.city)),
        radius_km: record.location.accuracy_radius.unwrap_or_default().into(),
    })
}

fn bytes(map: &[u8], at: usize, length: usize) -> Option<&[u8]> {
    map.get(at..at.checked_add(length)?)
}
fn u32_at(map: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes(map, at, 4)?.try_into().ok()?) as usize)
}

/// IP2Location BIN. Addresses inside the file count from one.
pub struct Bin {
    map: Mmap,
    /// Edition number; 3 and above have region and city.
    edition: u8,
    columns: usize,
    v4: Range,
    v6: Range,
}
struct Range {
    count: usize,
    base: usize,
    index: usize,
}

impl Bin {
    fn new(map: Mmap) -> anyhow::Result<Self> {
        let header = bytes(&map, 0, 32).ok_or_else(|| anyhow::anyhow!("file is too short"))?;
        let field = |at| u32_at(header, at).unwrap_or_default();
        let (edition, columns, product) = (header[0], usize::from(header[1]), header[29]);
        let v4 = Range {
            count: field(5),
            base: field(9),
            index: field(21),
        };
        let v6 = Range {
            count: field(13),
            base: field(17),
            index: field(25),
        };
        anyhow::ensure!(
            product <= 1 && (1..=26).contains(&edition) && columns >= 2 && v4.base > 0,
            "not an IP2Location database"
        );
        Ok(Self {
            edition,
            columns,
            v4,
            v6,
            map,
        })
    }

    fn lookup(&self, ip: IpAddr) -> Option<Answer> {
        let (range, width, key) = match ip {
            // The last address closes the table instead of starting a row.
            IpAddr::V4(ip) => (&self.v4, 4, u128::from(u32::from(ip).min(u32::MAX - 1))),
            IpAddr::V6(ip) => (&self.v6, 16, u128::from(ip).min(u128::MAX - 1)),
        };
        let row_length = width + (self.columns - 1) * 4;
        let row = |number: usize| -> Option<usize> {
            range
                .base
                .checked_sub(1)?
                .checked_add(number.checked_mul(row_length)?)
        };
        let start = |number: usize| -> Option<u128> {
            let mut value = [0; 16];
            value[..width].copy_from_slice(bytes(&self.map, row(number)?, width)?);
            Some(u128::from_le_bytes(value))
        };
        let (mut low, mut high) = (0, range.count.checked_sub(1)?);
        if range.index > 0 {
            let bucket = (key >> (width * 8 - 16)) as usize;
            let at = (range.index - 1).checked_add(bucket * 8)?;
            low = u32_at(&self.map, at)?;
            high = u32_at(&self.map, at + 4)?;
        }
        while low <= high {
            let middle = low + (high - low) / 2;
            if key < start(middle)? {
                high = middle.checked_sub(1)?;
            } else if key >= start(middle + 1)? {
                low = middle + 1;
            } else {
                let cells = row(middle)? + width;
                return Some(Answer {
                    country: self.text(cells)?,
                    region: self.detail(cells + 4)?,
                    city: self.detail(cells + 8)?,
                    radius_km: 0,
                });
            }
        }
        None
    }

    fn detail(&self, cell: usize) -> Option<String> {
        if self.edition < 3 {
            return Some(String::new());
        }
        self.text(cell)
    }

    /// The length-prefixed text a row's cell points to.
    fn text(&self, cell: usize) -> Option<String> {
        let at = u32_at(&self.map, cell)?;
        let length = usize::from(*self.map.get(at)?);
        Some(String::from_utf8_lossy(bytes(&self.map, at + 1, length)?).into_owned())
    }
}

/// ip2region xdb, which holds either IPv4 or IPv6 ranges.
pub struct Xdb {
    map: Mmap,
    width: usize,
}
const XDB_HEADER: usize = 256;

impl Xdb {
    fn new(map: Mmap) -> anyhow::Result<Self> {
        let header =
            bytes(&map, 0, XDB_HEADER).ok_or_else(|| anyhow::anyhow!("file is too short"))?;
        let number = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
        // Structure 2 is IPv4 only; structure 3 names the version it holds.
        let width = match (number(0), number(16)) {
            (2, _) | (3, 4) => 4,
            (3, 6) => 16,
            _ => anyhow::bail!("not an ip2region database"),
        };
        Ok(Self { map, width })
    }

    fn lookup(&self, ip: IpAddr) -> Option<String> {
        let octets = match ip {
            IpAddr::V4(ip) => ip.octets().to_vec(),
            IpAddr::V6(ip) => ip.octets().to_vec(),
        };
        if octets.len() != self.width {
            return None;
        }
        let key = |raw: &[u8]| -> Vec<u8> {
            // IPv4 is stored little-endian, IPv6 in network order.
            if self.width == 4 {
                raw.iter().rev().copied().collect()
            } else {
                raw.to_vec()
            }
        };
        let vector = XDB_HEADER + (usize::from(octets[0]) * 256 + usize::from(octets[1])) * 8;
        let (first, last) = (u32_at(&self.map, vector)?, u32_at(&self.map, vector + 4)?);
        let size = self.width * 2 + 6;
        let (mut low, mut high) = (0, last.checked_sub(first)? / size);
        while low <= high {
            let middle = low + (high - low) / 2;
            let row = bytes(&self.map, first.checked_add(middle * size)?, size)?;
            if octets < key(&row[..self.width]) {
                high = middle.checked_sub(1)?;
            } else if octets > key(&row[self.width..self.width * 2]) {
                low = middle + 1;
            } else {
                let tail = &row[self.width * 2..];
                let length = usize::from(u16::from_le_bytes([tail[0], tail[1]]));
                let text = bytes(&self.map, u32_at(tail, 2)?, length)?;
                return Some(String::from_utf8_lossy(text).into_owned());
            }
        }
        None
    }
}

/// Reads "Country|Province|City|ISP|ISO2". ip2region files Hong Kong, Macau
/// and Taiwan under CN; they are mapped to their own codes. Files in the older
/// "Country|Area|Province|City|ISP" layout have no code, so only their
/// mainland China rows are used.
fn parse_region(text: &str) -> Option<Answer> {
    let fields: Vec<&str> = text.split('|').collect();
    let [country, second, third, fourth, last] = fields[..] else {
        return None;
    };
    let code = last.trim().to_ascii_uppercase();
    let (mut code, mut region, mut city) = if valid_country(&code) {
        (code, second, third)
    } else if country == "中国" {
        ("CN".to_owned(), third, fourth)
    } else {
        return None;
    };
    if code == "CN" {
        for (marker, own) in [
            ("香港", "HK"),
            ("澳门", "MO"),
            ("澳門", "MO"),
            ("台湾", "TW"),
            ("臺灣", "TW"),
        ] {
            if region.contains(marker) {
                code = own.to_owned();
                region = "";
                if city.contains(marker) {
                    city = "";
                }
                break;
            }
        }
    }
    Some(Answer {
        country: code,
        region: region.to_owned(),
        city: city.to_owned(),
        radius_km: 0,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn write(name: &str, content: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }
    fn place(answer: Option<Answer>) -> [String; 3] {
        let answer = answer.unwrap_or_default();
        [answer.country, answer.region, answer.city]
    }

    /// An xdb whose whole address space is one range with `text`.
    pub(in crate::geoip) fn xdb(text: &str, v6: bool) -> Vec<u8> {
        let width = if v6 { 16 } else { 4 };
        let mut file = vec![0; XDB_HEADER];
        file[0] = 3;
        file[16] = if v6 { 6 } else { 4 };
        let segment = XDB_HEADER + 256 * 256 * 8;
        for _ in 0..256 * 256 {
            file.extend((segment as u32).to_le_bytes());
            file.extend((segment as u32).to_le_bytes());
        }
        file.extend(vec![0; width]);
        file.extend(vec![255; width]);
        file.extend((text.len() as u16).to_le_bytes());
        file.extend(((segment + width * 2 + 6) as u32).to_le_bytes());
        file.extend(text.as_bytes());
        file
    }

    /// A DB3 BIN: below 8.0.0.0 (or 2001::) nothing, above it `place`.
    fn bin(place: [&str; 3]) -> Vec<u8> {
        let mut file = vec![0; 32];
        (file[0], file[1], file[29]) = (3, 4, 1);
        let mut texts = Vec::new();
        for text in ["-", place[0], place[1], place[2]] {
            texts.push(file.len() as u32);
            file.push(text.len() as u8);
            file.extend(text.as_bytes());
        }
        let cells = |row: usize| -> Vec<u8> {
            let cells = if row == 1 {
                [texts[1], texts[2], texts[3]]
            } else {
                [texts[0]; 3]
            };
            cells.iter().flat_map(|cell| cell.to_le_bytes()).collect()
        };
        let put = |at: usize, value: usize, file: &mut Vec<u8>| {
            file[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes())
        };
        let base = file.len() + 1;
        put(5, 2, &mut file);
        put(9, base, &mut file);
        for (row, start) in [0, 8 << 24, u32::MAX].into_iter().enumerate() {
            file.extend(start.to_le_bytes());
            file.extend(cells(row));
        }
        let base = file.len() + 1;
        put(13, 2, &mut file);
        put(17, base, &mut file);
        for (row, start) in [0, 0x2001 << 112, u128::MAX].into_iter().enumerate() {
            file.extend(start.to_le_bytes());
            file.extend(cells(row));
        }
        file
    }

    #[test]
    fn ip2region_records_map_to_countries() {
        for (text, want) in [
            ("中国|广东省|深圳市|中国电信|CN", ["CN", "广东省", "深圳市"]),
            ("中国|香港特别行政区|0|香港宽频|CN", ["HK", "", "0"]),
            ("中国|台湾省|台北市|中华电信|CN", ["TW", "", "台北市"]),
            (
                "中国|澳门特别行政区|澳门特别行政区|澳门电讯|CN",
                ["MO", "", ""],
            ),
            (
                "Malaysia|Selangor|Bandar Kinrara|TM|MY",
                ["MY", "Selangor", "Bandar Kinrara"],
            ),
            ("中国|0|浙江省|杭州市|电信", ["CN", "浙江省", "杭州市"]),
        ] {
            assert_eq!(place(parse_region(text)), want, "{text}");
        }
        for text in ["Reserved|Reserved|Reserved|0|0", "美国|0|0|0|0", "a|b"] {
            assert_eq!(parse_region(text), None, "{text}");
        }
    }

    #[test]
    fn xdb_answers_only_its_own_ip_version() {
        let text = "中国|广东省|深圳市|中国电信|CN";
        for (v6, inside, outside) in [
            (false, "1.80.1.1", "2400:3200::1"),
            (true, "2400:3200::1", "1.80.1.1"),
        ] {
            let (_dir, path) = write("x.xdb", &xdb(text, v6));
            let db = Database::open(Kind::Ip2Region, &path).unwrap();
            assert_eq!(
                place(db.lookup(inside.parse().unwrap())),
                ["CN", "广东省", "深圳市"]
            );
            assert_eq!(db.lookup(outside.parse().unwrap()), None);
        }
    }

    #[test]
    fn bin_answers_both_ip_versions() {
        let (_dir, path) = write("x.bin", &bin(["US", "California", "Mountain View"]));
        let db = Database::open(Kind::Ip2Location, &path).unwrap();
        for ip in [
            "8.0.0.0",
            "8.8.8.8",
            "255.255.255.255",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert_eq!(
                place(db.lookup(ip.parse().unwrap())),
                ["US", "California", "Mountain View"],
                "{ip}"
            );
        }
        // "-" marks an address the database does not know.
        assert_eq!(db.lookup("7.255.255.255".parse().unwrap()), None);
        assert_eq!(db.lookup("::2".parse().unwrap()), None);
    }

    #[test]
    fn damaged_files_answer_nothing_and_never_panic() {
        let files = [
            (
                Kind::Ip2Location,
                bin(["US", "California", "Mountain View"]),
            ),
            (Kind::Ip2Region, xdb("中国|广东省|深圳市|电信|CN", false)),
        ];
        let ips = ["0.0.0.0", "8.8.8.8", "255.255.255.255", "2001::1", "::"];
        for (kind, content) in files {
            let mut damaged: Vec<Vec<u8>> = (0..64)
                .chain([content.len() / 2, content.len() - 1])
                .map(|length| content[..length.min(content.len())].to_vec())
                .collect();
            for at in 0..32 {
                let mut copy = content.clone();
                copy[at] = 0xff;
                damaged.push(copy);
            }
            let body = content.len() - 60;
            for at in body..content.len() {
                let mut copy = content.clone();
                copy[at] = 0xff;
                damaged.push(copy);
            }
            for content in damaged {
                let (_dir, path) = write("damaged", &content);
                if let Ok(db) = Database::open(kind, &path) {
                    for ip in ips {
                        db.lookup(ip.parse().unwrap());
                    }
                }
            }
        }
        for kind in [
            Kind::GeoLite2,
            Kind::Dbip,
            Kind::Ip2Location,
            Kind::Ip2Region,
        ] {
            let (_dir, path) = write("text", &[b'x'; 400]);
            assert!(Database::open(kind, &path).is_err(), "{kind:?}");
        }
    }

    /// `FERRY_TEST_GEOIP_FILES=dbip=C:/a.mmdb,ip2region=C:/b.xdb` checks real files.
    #[test]
    #[ignore = "needs real database files"]
    fn real_files_place_known_addresses() {
        for item in std::env::var("FERRY_TEST_GEOIP_FILES").unwrap().split(',') {
            let (family, path) = item.split_once('=').unwrap();
            let kind = [
                Kind::GeoLite2,
                Kind::Dbip,
                Kind::Ip2Location,
                Kind::Ip2Region,
            ]
            .into_iter()
            .find(|kind| kind.name() == family)
            .unwrap();
            let db = Database::open(kind, Path::new(path)).unwrap();
            for (ip, want) in [
                ("8.8.8.8", "US"),
                ("1.80.1.1", "CN"),
                ("60.48.10.10", "MY"),
                ("10.0.0.1", ""),
            ] {
                let got = place(db.lookup(ip.parse().unwrap()));
                println!("{family} {ip}: {got:?}");
                assert_eq!(got[0], want, "{family} {ip}");
            }
        }
    }
}
