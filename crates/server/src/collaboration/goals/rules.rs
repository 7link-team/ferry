use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PeriodKind {
    Year,
    Quarter,
    Month,
    Week,
}

impl PeriodKind {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Year => "year",
            Self::Quarter => "quarter",
            Self::Month => "month",
            Self::Week => "week",
        }
    }

    pub(super) fn bounds(self, anchor: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        let year = anchor.year();
        let month = anchor.month();
        let (start, months) = match self {
            Self::Year => (NaiveDate::from_ymd_opt(year, 1, 1)?, 12),
            Self::Quarter => (
                NaiveDate::from_ymd_opt(year, (month - 1) / 3 * 3 + 1, 1)?,
                3,
            ),
            Self::Month => (NaiveDate::from_ymd_opt(year, month, 1)?, 1),
            Self::Week => {
                let monday = anchor
                    .checked_sub_days(Days::new(anchor.weekday().num_days_from_monday().into()))?;
                (monday, 0)
            }
        };
        let end = if months == 0 {
            start.checked_add_days(Days::new(6))?
        } else {
            start.checked_add_months(Months::new(months))?.pred_opt()?
        };
        (start.year() >= 1 && end.year() <= 9999).then_some((start, end))
    }
}

const SCALE: i64 = 10_000;
const LIMIT: i64 = 1_000_000_000 * SCALE;

pub(super) fn parse_decimal(text: &str) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole.bytes().all(|value| value.is_ascii_digit())
        || (digits.contains('.') && fraction.is_empty())
        || fraction.len() > 4
        || !fraction.bytes().all(|value| value.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.parse::<i64>().ok()?.checked_mul(SCALE)?;
    let fraction_value = fraction.parse::<i64>().unwrap_or(0);
    let value = whole.checked_add(fraction_value * 10_i64.pow(4 - fraction.len() as u32))?;
    (value <= LIMIT).then_some(if negative { -value } else { value })
}

pub(super) fn decimal(value: i64) -> String {
    let magnitude = value.unsigned_abs();
    let sign = if value < 0 { "-" } else { "" };
    let scale = SCALE as u64;
    format!("{sign}{}.{:04}", magnitude / scale, magnitude % scale)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MeasureKind {
    Increase,
    Decrease,
    Binary,
}

impl MeasureKind {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Increase => "increase",
            Self::Decrease => "decrease",
            Self::Binary => "binary",
        }
    }

    pub(super) fn valid_range(self, baseline: i64, target: i64) -> bool {
        match self {
            Self::Increase => target > baseline,
            Self::Decrease => target < baseline,
            Self::Binary => (baseline, target) == (0, SCALE),
        }
    }

    pub(super) fn valid_actual(self, actual: i64) -> bool {
        !matches!(self, Self::Binary) || matches!(actual, 0 | SCALE)
    }

    pub(super) fn progress(self, baseline: i64, target: i64, actual: i64) -> Option<Progress> {
        if !self.valid_range(baseline, target) || !self.valid_actual(actual) {
            return None;
        }
        let (baseline, target, actual) =
            (i128::from(baseline), i128::from(target), i128::from(actual));
        let (distance, total) = match self {
            Self::Decrease => (baseline - actual, baseline - target),
            _ => (actual - baseline, target - baseline),
        };
        let scaled = distance.abs() * 10_000;
        let rounded = (scaled + total / 2) / total;
        let sign = if distance < 0 && rounded != 0 {
            "-"
        } else {
            ""
        };
        Some(Progress {
            percent: format!("{sign}{}.{:02}", rounded / 100, rounded % 100),
            attained: distance >= total,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Progress {
    percent: String,
    attained: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(date: &str) -> NaiveDate {
        NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn period_boundaries_include_iso_year_leap_month_and_quarter_end() {
        for (kind, anchor, start, end) in [
            (PeriodKind::Week, "2027-01-01", "2026-12-28", "2027-01-03"),
            (PeriodKind::Month, "2028-02-04", "2028-02-01", "2028-02-29"),
            (
                PeriodKind::Quarter,
                "2026-12-31",
                "2026-10-01",
                "2026-12-31",
            ),
            (PeriodKind::Year, "2026-05-31", "2026-01-01", "2026-12-31"),
        ] {
            assert_eq!(kind.bounds(date(anchor)), Some((date(start), date(end))));
        }
    }

    #[test]
    fn decimals_reject_precision_overflow_and_exponents() {
        for invalid in ["1.00001", "1000000000.0001", "1e2", "1.", ".", "-+2", "99a"] {
            assert_eq!(parse_decimal(invalid), None);
        }
        for valid in ["0", "-0.0001", "1000000000", "-1000000000", "94.125"] {
            let parsed = parse_decimal(valid).unwrap();
            assert_eq!(decimal(parsed), valid);
        }
    }

    #[test]
    fn progress_keeps_out_of_range_values_and_uses_unrounded_attainment() {
        let value = |value| parse_decimal(value).unwrap();
        for (kind, base, target, actual, percent, attained) in [
            (MeasureKind::Increase, "94", "98", "97.5", "87.50", false),
            (MeasureKind::Decrease, "10", "2", "0", "125.00", true),
            (MeasureKind::Increase, "0", "3", "-0.015", "-0.50", false),
            (MeasureKind::Increase, "0", "3", "2.9999", "100.00", false),
            (MeasureKind::Binary, "0", "1", "1", "100.00", true),
        ] {
            assert_eq!(
                kind.progress(value(base), value(target), value(actual)),
                Some(Progress {
                    percent: percent.into(),
                    attained
                }),
            );
        }
        assert_eq!(MeasureKind::Binary.progress(0, SCALE, SCALE / 2), None);
        assert_eq!(MeasureKind::Increase.progress(0, 0, 0), None);
    }
}
