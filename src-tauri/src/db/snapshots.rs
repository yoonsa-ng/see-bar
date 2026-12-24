//! Snapshots are the source of truth for every figure: each
//! successful refresh, and each manual balance entry, stores one, and the
//! panel's numbers are computed here.

use crate::error::{AppError, AppResult};
use crate::providers::{LeftKind, Reading, UsageWindow, iso, week_start};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

pub fn insert(conn: &Connection, key_id: i64, r: &Reading, at: DateTime<Utc>) -> AppResult<()> {
    insert_src(conn, key_id, r, at, "api")
}

fn insert_src(conn: &Connection, key_id: i64, r: &Reading, at: DateTime<Utc>, source: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO snapshots (key_id, ts, balance, currency, usage_window_json, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![key_id, iso(at), r.balance, r.currency, serde_json::to_string(&r.window).unwrap_or_default(), source],
    )?;
    Ok(())
}

/// A balance the user typed in (Class B/C). Becomes a snapshot, so
/// weekly use is still derived from the drops between entries.
pub fn insert_manual(conn: &Connection, key_id: i64, balance: f64, currency: &str, at: DateTime<Utc>) -> AppResult<()> {
    if !balance.is_finite() || balance < 0.0 || balance > 1e9 {
        return Err(AppError::Invalid("Enter a balance of zero or more.".into()));
    }
    let currency = currency.trim().to_ascii_uppercase();
    if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(AppError::Invalid("Currency is a 3-letter code, e.g. USD.".into()));
    }
    let r = Reading { balance: Some(balance), currency, window: UsageWindow::default() };
    insert_src(conn, key_id, &r, at, "manual")
}

/// Where the headline "week" figure came from (say whether a
/// number is exact, derived, or manual).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WeekBasis {
    /// Rolling 7 days, reported by the provider.
    Rolling,
    /// Rolling 7 days, derived from our own snapshots of an all-time counter.
    RollingDerived,
    /// Since Monday 00:00 UTC — until 7 days of history exist.
    Calendar,
    /// Balance drops between API snapshots, top-ups excluded (Class B).
    Derived,
    /// Balance drops between manual entries (Class C).
    Manual,
}

/// Per-key settings the figures depend on.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyCtx {
    pub budget: Option<f64>,
    pub threshold: Option<f64>,
}

/// The figures a row shows, computed from its snapshots.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub left: Option<f64>,
    pub currency: String,
    pub left_kind: LeftKind,
    pub limit: Option<f64>,
    pub limit_reset: Option<String>,
    /// Postpaid: the user's monthly budget and this month's spend.
    pub budget: Option<f64>,
    pub spent: Option<f64>,
    /// Headline: rolling 7 days when known, else calendar week.
    pub week: Option<f64>,
    pub week_basis: Option<WeekBasis>,
    pub rolling7: Option<f64>,
    pub rolling7_derived: bool,
    /// Mon–Sun (UTC), only while it describes this week.
    pub calendar_week: Option<f64>,
    pub week_start: String,
    /// Derived windows that start later than asked: history begins here.
    pub week_since: Option<String>,
    /// Top-ups seen in the last 7 days, excluded from use.
    pub top_ups: Option<f64>,
    pub today: Option<f64>,
    pub month: Option<f64>,
    pub org_wide: bool,
    pub complete_through: Option<String>,
    /// "api" or "manual": where the latest figure came from.
    pub source: String,
    /// Left is below the key's threshold.
    pub low: bool,
    /// When the latest snapshot was taken.
    pub as_of: String,
    pub history_since: String,
    /// Subscription keys: percent-used limits instead of money.
    pub limits: Vec<crate::plans::Limit>,
    pub note: Option<String>,
}

struct Snap {
    ts: String,
    balance: Option<f64>,
    currency: Option<String>,
    window: UsageWindow,
    source: String,
}

const COLS: &str = "SELECT ts, balance, currency, usage_window_json, source FROM snapshots WHERE key_id = ?1";

fn snap(r: &rusqlite::Row) -> rusqlite::Result<Snap> {
    let json: Option<String> = r.get(3)?;
    Ok(Snap {
        ts: r.get(0)?,
        balance: r.get(1)?,
        currency: r.get(2)?,
        window: json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
        source: r.get(4)?,
    })
}

/// How far before the 7-day mark a base snapshot may be for a derived rolling
/// figure. Older than that and the window would stretch well past 7 days.
const DERIVE_SLACK_HOURS: i64 = 24;

/// API snapshots older than this keep one a day: nothing the panel shows looks
/// further back in more detail, and exports would grow without end.
const DETAIL_DAYS: i64 = 35;

/// Drops all but each day's last API snapshot from older history. Manual
/// entries always stay.
pub fn thin(conn: &Connection, now: DateTime<Utc>) -> AppResult<usize> {
    Ok(conn.execute(
        "DELETE FROM snapshots WHERE source = 'api' AND ts < ?1 AND EXISTS (
             SELECT 1 FROM snapshots n
             WHERE n.key_id = snapshots.key_id AND n.source = 'api'
               AND n.ts > snapshots.ts AND n.ts < substr(snapshots.ts, 1, 10) || '~')",
        [format!("{}T00:00:00.000Z", (now - Duration::days(DETAIL_DAYS)).format("%Y-%m-%d"))],
    )?)
}

/// Spend between `from` and now from balance snapshots: every drop counts as
/// use, every rise as a top-up (excluded from use). Uses the last snapshot
/// before `from` as the base. `since` says where the window really starts when
/// that isn't `from`: at the first snapshot inside it when there is no base, or
/// at a base from well before it.
pub struct DeltaSpend {
    pub spend: f64,
    pub top_ups: f64,
    pub since: Option<String>,
}

fn delta_spend(conn: &Connection, key_id: i64, from: DateTime<Utc>, currency: &str) -> AppResult<Option<DeltaSpend>> {
    let from_s = iso(from);
    let base = conn
        .query_row(&format!("{COLS} AND ts < ?2 AND currency = ?3 ORDER BY ts DESC, id DESC LIMIT 1"), params![key_id, from_s, currency], snap)
        .optional()?;
    let mut stmt = conn.prepare(&format!("{COLS} AND ts >= ?2 AND currency = ?3 ORDER BY ts, id"))?;
    let inside = stmt.query_map(params![key_id, from_s, currency], snap)?.collect::<Result<Vec<_>, _>>()?;
    let since = match &base {
        None => inside.first().map(|s| s.ts.clone()),
        Some(b) => Some(b.ts.clone()).filter(|ts| *ts < iso(from - Duration::hours(DERIVE_SLACK_HOURS))),
    };
    let seq: Vec<f64> = base.iter().chain(inside.iter()).filter_map(|s| s.balance).collect();
    if seq.len() < 2 {
        return Ok(None);
    }
    let (mut spend, mut top_ups) = (0.0, 0.0);
    for w in seq.windows(2) {
        let d = w[0] - w[1];
        if d > 0.0 { spend += d } else { top_ups -= d }
    }
    Ok(Some(DeltaSpend { spend, top_ups, since }))
}

pub fn summary(conn: &Connection, key_id: i64, now: DateTime<Utc>, ctx: KeyCtx) -> AppResult<Option<Summary>> {
    let Some(latest) = conn
        .query_row(&format!("{COLS} ORDER BY ts DESC, id DESC LIMIT 1"), [key_id], snap)
        .optional()?
    else {
        return Ok(None);
    };
    let first: String = conn.query_row("SELECT MIN(ts) FROM snapshots WHERE key_id = ?1", [key_id], |r| r.get(0))?;
    let w = &latest.window;
    let currency = latest.currency.clone().unwrap_or_else(|| "USD".into());
    let this_week = iso(week_start(now));

    let mut rolling7 = w.rolling7;
    let mut derived = false;
    let mut calendar_week = w.calendar_week.filter(|_| w.week_start.as_deref() == Some(this_week.as_str()));
    let mut week_since = None;
    let mut top_ups = None;
    let mut delta_basis = None;

    let balance_only = w.rolling7.is_none() && w.cumulative.is_none() && w.calendar_week.is_none() && latest.balance.is_some();
    if balance_only {
        // Class B and manual: weekly use = balance drops, top-ups excluded.
        delta_basis = Some(if latest.source == "manual" { WeekBasis::Manual } else { WeekBasis::Derived });
        if let Some(d) = delta_spend(conn, key_id, now - Duration::days(7), &currency)? {
            rolling7 = Some(d.spend);
            top_ups = Some(d.top_ups);
            week_since = d.since;
            derived = true;
        }
        // Drops that may predate Monday aren't "this week".
        let monday = week_start(now);
        calendar_week = delta_spend(conn, key_id, monday, &currency)?
            .filter(|d| d.since.as_ref().is_none_or(|s| *s >= iso(monday)))
            .map(|d| d.spend);
    } else if rolling7.is_none() {
        // Counter providers (OpenRouter): growth since ~7 days ago.
        if let Some(cum_now) = w.cumulative {
            let mark = now - Duration::days(7);
            let base = conn
                .query_row(
                    &format!("{COLS} AND ts <= ?2 AND ts >= ?3 ORDER BY ts DESC LIMIT 1"),
                    params![key_id, iso(mark), iso(mark - Duration::hours(DERIVE_SLACK_HOURS))],
                    snap,
                )
                .optional()?;
            if let Some(cum_then) = base.and_then(|b| b.window.cumulative) {
                rolling7 = Some((cum_now - cum_then).max(0.0));
                derived = true;
            }
        }
    }

    let (week, week_basis) = match (rolling7, calendar_week, delta_basis) {
        (Some(r), _, Some(b)) => (Some(r), Some(b)),
        (Some(r), _, None) => (Some(r), Some(if derived { WeekBasis::RollingDerived } else { WeekBasis::Rolling })),
        (None, Some(c), _) => (Some(c), Some(WeekBasis::Calendar)),
        (None, None, _) => (None, None),
    };

    // Providers count days and months in UTC: yesterday's "today" and last
    // month's spend say nothing about now.
    let same = |len: usize| latest.ts.get(..len) == iso(now).get(..len);
    let today = w.today.filter(|_| same(10));
    let month = w.month.filter(|_| same(7));

    // "Left" by billing type.
    let (left, spent) = match w.left_kind {
        LeftKind::Budget => (ctx.budget.zip(month).map(|(b, m)| b - m), month),
        _ => (latest.balance, None),
    };
    let low = matches!((left, ctx.threshold), (Some(l), Some(t)) if l < t);

    Ok(Some(Summary {
        left,
        currency,
        left_kind: w.left_kind,
        limit: w.limit,
        limit_reset: w.limit_reset.clone(),
        budget: ctx.budget,
        spent,
        week,
        week_basis,
        rolling7,
        rolling7_derived: derived,
        calendar_week,
        week_start: this_week,
        week_since,
        top_ups,
        today,
        month,
        org_wide: w.org_wide,
        complete_through: w.complete_through.clone(),
        source: latest.source,
        low,
        as_of: latest.ts,
        history_since: first,
        limits: w.limits.clone(),
        note: w.note.clone(),
    }))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    pub day: String,
    pub value: f64,
}

/// One point per day for the last 30 days (the day's last snapshot): balance
/// for prepaid and capped keys, month-to-date spend for budget keys.
pub fn history(conn: &Connection, key_id: i64, now: DateTime<Utc>) -> AppResult<Vec<Point>> {
    let from = iso(now - Duration::days(30));
    let mut stmt = conn.prepare(&format!("{COLS} AND ts >= ?2 ORDER BY ts, id"))?;
    let snaps = stmt.query_map(params![key_id, from], snap)?.collect::<Result<Vec<_>, _>>()?;
    let mut out: Vec<Point> = Vec::new();
    for s in snaps {
        let value = match s.window.left_kind {
            LeftKind::Budget => s.window.month,
            _ => s.balance,
        };
        let Some(value) = value else { continue };
        let day = s.ts.get(..10).unwrap_or(&s.ts).to_owned();
        match out.last_mut() {
            Some(p) if p.day == day => p.value = value,
            _ => out.push(Point { day, value }),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{keys, open};
    use crate::vault::SecretKey;
    use chrono::TimeZone;

    fn setup_with(provider: &str) -> (tempfile::TempDir, Connection, i64) {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("v.db")).unwrap();
        let id = keys::insert(
            &conn,
            keys::NewKey {
                provider_id: provider.into(),
                label: "t".into(),
                secret: SecretKey::new("sk-or-v1-FAKEFAKE0003".into()),
                custom_name: None,
                custom_base_url: None,
            },
        )
        .unwrap()
        .id;
        (dir, conn, id)
    }

    fn setup() -> (tempfile::TempDir, Connection, i64) {
        setup_with("openrouter")
    }

    fn summ(conn: &Connection, id: i64, now: DateTime<Utc>) -> Summary {
        summary(conn, id, now, KeyCtx::default()).unwrap().unwrap()
    }

    fn or_reading(at: DateTime<Utc>, cumulative: f64, weekly: f64) -> Reading {
        Reading {
            balance: Some(10.0),
            currency: "USD".into(),
            window: UsageWindow {
                left_kind: LeftKind::Limit,
                calendar_week: Some(weekly),
                week_start: Some(iso(week_start(at))),
                cumulative: Some(cumulative),
                ..Default::default()
            },
        }
    }

    fn bal(b: f64, cur: &str) -> Reading {
        Reading { balance: Some(b), currency: cur.into(), window: UsageWindow::default() }
    }

    #[test]
    fn calendar_week_until_seven_days_of_history() {
        let (_d, conn, id) = setup();
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap(); // Friday
        insert(&conn, id, &or_reading(now - Duration::days(2), 20.0, 1.0), now - Duration::days(2)).unwrap();
        insert(&conn, id, &or_reading(now, 23.0, 4.0), now).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!(s.week, Some(4.0));
        assert_eq!(s.week_basis, Some(WeekBasis::Calendar));
        assert_eq!(s.rolling7, None);
        assert_eq!(s.left, Some(10.0));
    }

    #[test]
    fn rolling_derived_from_cumulative_counter() {
        let (_d, conn, id) = setup();
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        let then = now - Duration::days(7) - Duration::hours(3);
        insert(&conn, id, &or_reading(then, 20.0, 9.0), then).unwrap();
        insert(&conn, id, &or_reading(now, 26.5, 4.0), now).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!(s.week, Some(6.5));
        assert_eq!(s.week_basis, Some(WeekBasis::RollingDerived));
        assert_eq!(s.calendar_week, Some(4.0));
    }

    #[test]
    fn base_too_old_is_not_used() {
        let (_d, conn, id) = setup();
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        let then = now - Duration::days(10);
        insert(&conn, id, &or_reading(then, 5.0, 1.0), then).unwrap();
        insert(&conn, id, &or_reading(now, 26.5, 4.0), now).unwrap();
        assert_eq!(summ(&conn, id, now).week_basis, Some(WeekBasis::Calendar));
    }

    #[test]
    fn last_weeks_calendar_figure_is_dropped() {
        let (_d, conn, id) = setup();
        let then = Utc.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).unwrap();
        insert(&conn, id, &or_reading(then, 20.0, 9.0), then).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!((s.calendar_week, s.week), (None, None));
        assert_eq!(s.as_of, iso(then));
    }

    #[test]
    fn provider_rolling_figure_wins() {
        let (_d, conn, id) = setup();
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        let r = Reading {
            balance: Some(12.34),
            currency: "USD".into(),
            window: UsageWindow { rolling7: Some(1.5), calendar_week: Some(1.0), week_start: Some(iso(week_start(now))), ..Default::default() },
        };
        insert(&conn, id, &r, now).unwrap();
        assert_eq!((summ(&conn, id, now).week, summ(&conn, id, now).week_basis), (Some(1.5), Some(WeekBasis::Rolling)));
    }

    #[test]
    fn no_snapshots_no_summary() {
        let (_d, conn, id) = setup();
        assert_eq!(summary(&conn, id, Utc::now(), KeyCtx::default()).unwrap(), None);
    }

    /// a top-up is excluded from usage.
    #[test]
    fn top_up_is_excluded_from_usage() {
        let (_d, conn, id) = setup_with("deepseek");
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap(); // Friday
        let at = |h: i64| now - Duration::hours(h);
        // 8 days ago 100 → spend 5 → top up +50 → spend 7 → spend 3
        insert(&conn, id, &bal(100.0, "CNY"), at(8 * 24)).unwrap();
        insert(&conn, id, &bal(95.0, "CNY"), at(6 * 24)).unwrap();
        insert(&conn, id, &bal(145.0, "CNY"), at(5 * 24)).unwrap();
        insert(&conn, id, &bal(138.0, "CNY"), at(2 * 24)).unwrap();
        insert(&conn, id, &bal(135.0, "CNY"), now).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!(s.rolling7, Some(15.0)); // 5 + 7 + 3, not 100 − 135
        assert_eq!(s.top_ups, Some(50.0));
        assert_eq!(s.week_basis, Some(WeekBasis::Derived));
        assert_eq!(s.week_since, None);
        // Since Monday Dec 14 00:00: base 145 (Dec 13) → 138 → 135.
        assert_eq!(s.calendar_week, Some(10.0));
        assert_eq!((s.left, s.currency.as_str()), (Some(135.0), "CNY"));
    }

    #[test]
    fn an_old_base_says_where_it_starts() {
        let (_d, conn, id) = setup_with("mistral");
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        insert_manual(&conn, id, 50.0, "USD", now - Duration::days(40)).unwrap();
        insert_manual(&conn, id, 20.0, "USD", now).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!((s.rolling7, s.week_since), (Some(30.0), Some(iso(now - Duration::days(40)))));
        assert_eq!(s.calendar_week, None);
    }

    #[test]
    fn last_months_spend_is_not_this_months() {
        let (_d, conn, id) = setup_with("openai");
        let r = Reading {
            balance: None,
            currency: "USD".into(),
            window: UsageWindow { left_kind: LeftKind::Budget, today: Some(7.0), month: Some(95.0), ..Default::default() },
        };
        insert(&conn, id, &r, Utc.with_ymd_and_hms(2026, 12, 31, 22, 0, 0).unwrap()).unwrap();
        let ctx = KeyCtx { budget: Some(100.0), threshold: Some(10.0) };
        let at = |t| summary(&conn, id, t, ctx).unwrap().unwrap();
        let s = at(Utc.with_ymd_and_hms(2026, 12, 31, 23, 0, 0).unwrap());
        assert_eq!((s.today, s.month, s.left, s.low), (Some(7.0), Some(95.0), Some(5.0), true));
        let s = at(Utc.with_ymd_and_hms(2027, 1, 12, 9, 0, 0).unwrap());
        assert_eq!((s.today, s.month, s.left, s.low), (None, None, None, false));
    }

    #[test]
    fn old_history_thins_to_one_a_day() {
        let (_d, conn, id) = setup_with("deepseek");
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        for h in 0..48 {
            insert(&conn, id, &bal(100.0 - h as f64, "USD"), Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap() + Duration::hours(h)).unwrap();
            insert(&conn, id, &bal(10.0, "USD"), now - Duration::hours(h)).unwrap();
        }
        insert_manual(&conn, id, 77.0, "USD", Utc.with_ymd_and_hms(2026, 10, 1, 5, 30, 0).unwrap()).unwrap();
        assert_eq!(thin(&conn, now).unwrap(), 46);
        let old: Vec<f64> = conn
            .prepare("SELECT balance FROM snapshots WHERE ts < '2026-11' ORDER BY ts")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(old, [77.0, 77.0, 53.0]); // manual, then each day's last
        assert_eq!(thin(&conn, now).unwrap(), 0);
    }

    #[test]
    fn short_history_says_where_it_starts() {
        let (_d, conn, id) = setup_with("deepseek");
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        insert(&conn, id, &bal(20.0, "USD"), now - Duration::days(2)).unwrap();
        insert(&conn, id, &bal(18.5, "USD"), now).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!(s.rolling7, Some(1.5));
        assert_eq!(s.week_since, Some(iso(now - Duration::days(2))));
    }

    #[test]
    fn currency_switch_is_not_counted_as_use() {
        let (_d, conn, id) = setup_with("deepseek");
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        insert(&conn, id, &bal(700.0, "CNY"), now - Duration::days(3)).unwrap();
        insert(&conn, id, &bal(100.0, "USD"), now - Duration::days(2)).unwrap();
        insert(&conn, id, &bal(98.0, "USD"), now).unwrap();
        assert_eq!(summ(&conn, id, now).rolling7, Some(2.0));
    }

    #[test]
    fn manual_entries_are_labelled_manual() {
        let (_d, conn, id) = setup_with("groq");
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        insert_manual(&conn, id, 40.0, "usd", now - Duration::days(3)).unwrap();
        insert_manual(&conn, id, 31.0, "USD", now).unwrap();
        let s = summ(&conn, id, now);
        assert_eq!((s.week, s.week_basis, s.source.as_str()), (Some(9.0), Some(WeekBasis::Manual), "manual"));
        assert!(insert_manual(&conn, id, -1.0, "USD", now).is_err());
        assert!(insert_manual(&conn, id, 1.0, "dollars", now).is_err());
    }

    #[test]
    fn budget_left_and_threshold() {
        let (_d, conn, id) = setup_with("openai");
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        let r = Reading {
            balance: None,
            currency: "USD".into(),
            window: UsageWindow { left_kind: LeftKind::Budget, rolling7: Some(30.0), month: Some(80.0), org_wide: true, ..Default::default() },
        };
        insert(&conn, id, &r, now).unwrap();
        let s = summary(&conn, id, now, KeyCtx { budget: Some(100.0), threshold: Some(25.0) }).unwrap().unwrap();
        assert_eq!((s.left, s.spent, s.low), (Some(20.0), Some(80.0), true));
        let s = summary(&conn, id, now, KeyCtx { budget: None, threshold: Some(25.0) }).unwrap().unwrap();
        assert_eq!((s.left, s.low), (None, false));
    }

    #[test]
    fn history_keeps_last_value_per_day() {
        let (_d, conn, id) = setup_with("deepseek");
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        insert(&conn, id, &bal(10.0, "USD"), now - Duration::hours(30)).unwrap();
        insert(&conn, id, &bal(9.0, "USD"), now - Duration::hours(2)).unwrap();
        insert(&conn, id, &bal(8.0, "USD"), now).unwrap();
        insert(&conn, id, &bal(50.0, "USD"), now - Duration::days(40)).unwrap();
        let h = history(&conn, id, now).unwrap();
        assert_eq!(h, vec![Point { day: "2026-12-17".into(), value: 10.0 }, Point { day: "2026-12-18".into(), value: 8.0 }]);
    }
}
