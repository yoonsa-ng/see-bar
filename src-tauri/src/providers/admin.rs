//! Shared math for admin-key providers (OpenAI, Anthropic): both report the
//! organization's cost in daily UTC buckets. One request covers the month,
//! the calendar week and the last 7 days.

use super::{LeftKind, Reading, UsageWindow, iso, week_start};
use chrono::{DateTime, Datelike, Duration, Utc};

/// Earliest day the windows need: month start, Monday, or 6 days ago.
pub fn range_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let today = now.date_naive().and_hms_opt(0, 0, 0).expect("midnight").and_utc();
    let month = now.date_naive().with_day(1).expect("day 1").and_hms_opt(0, 0, 0).expect("midnight").and_utc();
    month.min(week_start(now)).min(today - Duration::days(6))
}

/// Turns daily USD buckets (bucket start, amount) into a reading.
pub fn reading(days: &[(DateTime<Utc>, f64)], now: DateTime<Utc>, complete_through: Option<String>) -> Reading {
    let today = now.date_naive().and_hms_opt(0, 0, 0).expect("midnight").and_utc();
    let month_start = now.date_naive().with_day(1).expect("day 1").and_hms_opt(0, 0, 0).expect("midnight").and_utc();
    let monday = week_start(now);
    let sum = |from: DateTime<Utc>| days.iter().filter(|(d, _)| *d >= from).map(|(_, v)| v).sum::<f64>();
    Reading {
        balance: None,
        currency: "USD".into(),
        window: UsageWindow {
            left_kind: LeftKind::Budget,
            rolling7: Some(sum(today - Duration::days(6))),
            calendar_week: Some(sum(monday)),
            week_start: Some(iso(monday)),
            today: Some(sum(today)),
            month: Some(sum(month_start)),
            org_wide: true,
            complete_through,
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn windows_from_daily_buckets() {
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 15, 0, 0).unwrap(); // Fri
        assert_eq!(iso(range_start(now)), "2026-12-01T00:00:00.000Z");
        let d = |day| Utc.with_ymd_and_hms(2026, 12, day, 0, 0, 0).unwrap();
        let days = vec![(d(1), 10.0), (d(11), 1.0), (d(12), 2.0), (d(14), 3.0), (d(18), 4.0)];
        let r = reading(&days, now, None);
        assert_eq!(r.window.month, Some(20.0));
        assert_eq!(r.window.calendar_week, Some(7.0)); // Mon 14 onwards
        assert_eq!(r.window.rolling7, Some(9.0)); // 12th onwards
        assert_eq!(r.window.today, Some(4.0));
        assert_eq!(r.window.left_kind, LeftKind::Budget);
    }

    #[test]
    fn range_reaches_back_past_month_start_early_in_month() {
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 9, 0, 0).unwrap(); // Wed
        assert_eq!(iso(range_start(now)), "2026-11-26T00:00:00.000Z");
    }
}
