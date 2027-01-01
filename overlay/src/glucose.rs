//! Reading and alert rules, kept free of network and UI code so they can be tested.

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Deserializer};

pub const TARGET_LOW: i32 = 70;
pub const TARGET_HIGH: i32 = 180;
/// Same limit as the dashboard.
const STALE_MINUTES: i64 = 10;
/// A reading further ahead than this means a wrong clock, so its age cannot be trusted.
const MAX_FUTURE_MINUTES: i64 = 5;
/// In mg/dL per minute: 2 is a fall of 10 in 5 minutes.
const FAST_RATE: f64 = 2.0;
const SLOW_RATE: f64 = 1.0;
/// A fast drop only alerts from here down; above it the state is just "falling".
const FAST_DROP_BELOW: i32 = 120;
/// How far above a threshold glucose must climb before that alert can fire again.
const REARM_MARGIN: i32 = 5;
const LOW_REPEAT_MINUTES: i64 = 10;
/// Consecutive polls without data before notifying (the window shows it at once).
const NO_DATA_POLLS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trend {
    FallingFast,
    Falling,
    Steady,
    Rising,
    RisingFast,
}

impl Trend {
    fn from_api(name: &str) -> Option<Self> {
        match name {
            "SingleDown" => Some(Self::FallingFast),
            "FortyFiveDown" => Some(Self::Falling),
            "Flat" => Some(Self::Steady),
            "FortyFiveUp" => Some(Self::Rising),
            "SingleUp" => Some(Self::RisingFast),
            _ => None,
        }
    }

    fn from_rate(rate: f64) -> Self {
        match rate {
            r if r <= -FAST_RATE => Self::FallingFast,
            r if r <= -SLOW_RATE => Self::Falling,
            r if r >= FAST_RATE => Self::RisingFast,
            r if r >= SLOW_RATE => Self::Rising,
            _ => Self::Steady,
        }
    }

    pub fn is_falling(self) -> bool {
        matches!(self, Self::Falling | Self::FallingFast)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FallingFast => "caindo rápido",
            Self::Falling => "caindo",
            Self::Steady => "estável",
            Self::Rising => "subindo",
            Self::RisingFast => "subindo rápido",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Reading {
    pub ts: DateTime<Utc>,
    pub mgdl: i32,
    #[serde(default, deserialize_with = "trend_from_api")]
    pub trend: Option<Trend>,
}

fn trend_from_api<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Trend>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.and_then(|name| Trend::from_api(&name)))
}

/// In increasing order of severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Normal,
    Falling,
    Low90,
    Low80,
    FastDrop,
    Low70,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Forecast {
    pub end: DateTime<Utc>,
    pub mgdl: f64,
    /// When it crosses the low target, if within 1 hour.
    pub low_at: Option<DateTime<Utc>>,
    /// When it crosses the high target, if within 1 hour.
    pub high_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub latest: Reading,
    pub trend: Option<Trend>,
    pub level: Level,
    pub forecast: Option<Forecast>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum View {
    Live(Status),
    /// The last value must never be shown as if it were current.
    NoData { reason: String, last: Option<Reading> },
}

/// Evaluates readings sorted by time. `problem` is the connection failure, if any.
pub fn evaluate(readings: &[Reading], problem: Option<&str>, now: DateTime<Utc>) -> View {
    let last = readings.last().cloned();
    let no_data = |reason: &str| View::NoData { reason: reason.to_owned(), last: last.clone() };
    if let Some(problem) = problem {
        return no_data(problem);
    }
    let Some(latest) = &last else {
        return no_data("nenhuma leitura recebida");
    };
    let age = now - latest.ts;
    if age > TimeDelta::minutes(STALE_MINUTES) {
        return no_data("sem leitura nova do sensor");
    }
    if age < -TimeDelta::minutes(MAX_FUTURE_MINUTES) {
        return no_data("relógio do PC diferente do sensor");
    }

    let trend = trend(readings);
    let fast = trend == Some(Trend::FallingFast) && latest.mgdl <= FAST_DROP_BELOW;
    let level = match latest.mgdl {
        ..=70 => Level::Low70,
        _ if fast => Level::FastDrop,
        ..=80 => Level::Low80,
        ..=90 => Level::Low90,
        _ if trend.is_some_and(Trend::is_falling) => Level::Falling,
        _ => Level::Normal,
    };
    View::Live(Status { latest: latest.clone(), trend, level, forecast: forecast(readings) })
}

/// The sensor arrow can be missing or late; if the readings show a fall, the fall wins.
fn trend(readings: &[Reading]) -> Option<Trend> {
    let measured = recent_rate(readings).map(Trend::from_rate);
    let sensor = readings.last()?.trend;
    match (sensor, measured) {
        (Some(Trend::FallingFast), _) => sensor,
        (_, Some(m)) if m.is_falling() => measured,
        _ => sensor.or(measured),
    }
}

/// Change per minute since the reading closest to 5 minutes earlier.
fn recent_rate(readings: &[Reading]) -> Option<f64> {
    let latest = readings.last()?;
    let age = |r: &Reading| (latest.ts - r.ts).num_seconds() as f64 / 60.0;
    let before = readings
        .iter()
        .filter(|r| (3.0..=8.0).contains(&age(r)))
        .min_by(|a, b| (age(a) - 5.0).abs().total_cmp(&(age(b) - 5.0).abs()))?;
    Some(f64::from(latest.mgdl - before.mgdl) / age(before))
}

/// Same math as the dashboard (internal/web/chart.go): a line through the last 15 minutes,
/// up to 1 hour ahead, stopping at the low target if it gets there first.
fn forecast(readings: &[Reading]) -> Option<Forecast> {
    const HORIZON: f64 = 60.0;
    let latest = readings.last()?;
    let cutoff = latest.ts - TimeDelta::minutes(15);
    let first = readings.iter().find(|r| r.ts >= cutoff)?;
    let minutes = (latest.ts - first.ts).num_seconds() as f64 / 60.0;
    if minutes <= 0.0 {
        return None;
    }
    let value = f64::from(latest.mgdl);
    let rate = (value - f64::from(first.mgdl)) / minutes;
    let at = |m: f64| latest.ts + TimeDelta::seconds((m * 60.0).round() as i64);
    let crosses = |target: i32| {
        let m = (f64::from(target) - value) / rate;
        (rate != 0.0 && m > 0.0 && m < HORIZON).then(|| at(m))
    };
    let high_at = crosses(TARGET_HIGH);
    if latest.mgdl > TARGET_LOW
        && let Some(low_at) = crosses(TARGET_LOW)
    {
        return Some(Forecast { end: low_at, mgdl: TARGET_LOW.into(), low_at: Some(low_at), high_at });
    }
    let end = crosses(0).unwrap_or_else(|| at(HORIZON));
    Some(Forecast { end, mgdl: (value + rate * HORIZON).max(0.0), low_at: None, high_at })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub title: String,
    pub body: String,
    pub sound: bool,
}

/// Decides when to notify: once per threshold on each descent, not on every poll.
#[derive(Default)]
pub struct Alerts {
    fired90: bool,
    fired80: bool,
    fired70: Option<DateTime<Utc>>,
    fired_fast: bool,
    no_data_polls: u32,
}

impl Alerts {
    pub fn update(&mut self, view: &View, now: DateTime<Utc>) -> Option<Alert> {
        match view {
            View::NoData { reason, last } => {
                self.no_data_polls = self.no_data_polls.saturating_add(1);
                (self.no_data_polls == NO_DATA_POLLS).then(|| Alert {
                    title: "Glicose: SEM DADOS".into(),
                    body: match last {
                        Some(r) => format!(
                            "{reason}. Última leitura: {} mg/dL há {} min.",
                            r.mgdl,
                            (now - r.ts).num_minutes().max(0)
                        ),
                        None => format!("{reason}."),
                    },
                    sound: false,
                })
            }
            View::Live(status) => {
                self.no_data_polls = 0;
                self.update_live(status, now)
            }
        }
    }

    fn update_live(&mut self, status: &Status, now: DateTime<Utc>) -> Option<Alert> {
        let mgdl = status.latest.mgdl;
        // Climbed far enough: the next descent alerts again.
        self.fired90 &= mgdl < 90 + REARM_MARGIN;
        self.fired80 &= mgdl < 80 + REARM_MARGIN;
        self.fired70 = self.fired70.filter(|_| mgdl < 70 + REARM_MARGIN);
        self.fired_fast &= status.trend.is_some_and(Trend::is_falling);

        let repeat = self.fired70.is_none_or(|t| now - t >= TimeDelta::minutes(LOW_REPEAT_MINUTES));
        let fast = status.trend == Some(Trend::FallingFast) && mgdl <= FAST_DROP_BELOW;
        // Most severe first; a single alert when several apply at once.
        let title = if mgdl <= 70 && repeat {
            Some(format!("HIPO: glicose {mgdl}"))
        } else if mgdl <= 70 {
            None
        } else if mgdl <= 80 && !self.fired80 {
            Some(format!("Glicose {mgdl}: chegou a 80"))
        } else if fast && !self.fired_fast {
            Some(format!("Glicose {mgdl}: queda rápida"))
        } else if mgdl <= 90 && !self.fired90 {
            Some(format!("Glicose {mgdl}: chegou a 90"))
        } else {
            None
        };

        self.fired90 |= mgdl <= 90;
        self.fired80 |= mgdl <= 80;
        self.fired_fast |= fast;
        if mgdl <= 70 && repeat {
            self.fired70 = Some(now);
        }

        title.map(|title| {
            let mut body = status.trend.map_or("tendência desconhecida", Trend::label).to_owned();
            if let Some(at) = status.forecast.and_then(|f| f.low_at).filter(|at| *at > now) {
                body += &format!(", chega a 70 em cerca de {} min", (at - now).num_minutes().max(1));
            }
            Alert { title, body, sound: mgdl <= 70 }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2027-01-01T03:00:00Z".parse().unwrap()
    }

    /// Readings as (minutes ago, mg/dL), oldest first.
    fn readings(points: &[(i64, i32)]) -> Vec<Reading> {
        points
            .iter()
            .map(|&(m, mgdl)| Reading { ts: now() - TimeDelta::minutes(m), mgdl, trend: None })
            .collect()
    }

    fn live(points: &[(i64, i32)]) -> Status {
        match evaluate(&readings(points), None, now()) {
            View::Live(status) => status,
            other => panic!("esperava leitura atual, veio {other:?}"),
        }
    }

    fn flat(mgdl: i32) -> Status {
        live(&[(15, mgdl), (10, mgdl), (5, mgdl), (0, mgdl)])
    }

    /// Feeds a sequence of steady values and returns the alert titles.
    fn run(values: &[i32]) -> Vec<String> {
        let mut alerts = Alerts::default();
        values
            .iter()
            .filter_map(|&v| alerts.update(&View::Live(flat(v)), now()))
            .map(|a| a.title)
            .collect()
    }

    #[test]
    fn levels_follow_the_thresholds() {
        for (mgdl, level) in [
            (121, Level::Normal), (91, Level::Normal), (90, Level::Low90), (81, Level::Low90),
            (80, Level::Low80), (71, Level::Low80), (70, Level::Low70), (40, Level::Low70),
        ] {
            assert_eq!(flat(mgdl).level, level, "{mgdl}");
        }
    }

    #[test]
    fn falling_is_highlighted_above_the_thresholds() {
        let s = live(&[(5, 136), (0, 130)]);
        assert_eq!((s.trend, s.level), (Some(Trend::Falling), Level::Falling));
    }

    #[test]
    fn fast_drop_alerts_before_reaching_90() {
        let s = live(&[(5, 115), (0, 104)]);
        assert_eq!((s.trend, s.level), (Some(Trend::FallingFast), Level::FastDrop));
        let alert = Alerts::default().update(&View::Live(s), now()).unwrap();
        assert_eq!(alert.title, "Glicose 104: queda rápida");
        // Far from 100, the same speed is just "falling".
        assert_eq!(live(&[(5, 211), (0, 200)]).level, Level::Falling);
    }

    #[test]
    fn sensor_arrow_counts_and_measured_fall_wins_over_a_late_arrow() {
        let mut r = readings(&[(0, 110)]);
        r[0].trend = Some(Trend::FallingFast);
        assert_eq!(trend(&r), Some(Trend::FallingFast));
        let mut r = readings(&[(5, 115), (0, 100)]);
        r[1].trend = Some(Trend::Steady);
        assert_eq!(trend(&r), Some(Trend::FallingFast));
    }

    #[test]
    fn rate_uses_time_and_not_row_count() {
        // History every 15 minutes: no reading near 5 minutes ago.
        assert_eq!(recent_rate(&readings(&[(30, 200), (15, 150), (0, 100)])), None);
        // One reading per minute: compares with the one 5 minutes ago.
        let r = readings(&[(7, 130), (6, 125), (5, 120), (4, 118), (1, 111), (0, 110)]);
        assert_eq!(recent_rate(&r), Some(-2.0));
    }

    #[test]
    fn rising_while_low_keeps_the_level_but_is_not_falling() {
        let s = live(&[(5, 78), (0, 85)]);
        assert_eq!((s.trend, s.level), (Some(Trend::Rising), Level::Low90));
    }

    #[test]
    fn old_missing_or_failed_data_is_never_shown_as_current() {
        assert!(matches!(evaluate(&readings(&[(10, 120)]), None, now()), View::Live(_)));
        for (points, problem) in [(vec![(11, 120)], None), (vec![], None), (vec![(0, 120)], Some("x")), (vec![(-6, 120)], None)] {
            assert!(matches!(evaluate(&readings(&points), problem, now()), View::NoData { .. }), "{points:?}");
        }
    }

    #[test]
    fn each_threshold_notifies_once_per_descent() {
        assert_eq!(
            run(&[100, 90, 88, 91, 89, 80, 78, 82, 79, 70, 68]),
            ["Glicose 90: chegou a 90", "Glicose 80: chegou a 80", "HIPO: glicose 70"]
        );
    }

    #[test]
    fn recovering_rearms_the_alerts() {
        assert_eq!(run(&[88, 96, 89]).len(), 2);
        assert_eq!(run(&[69, 76, 70]), ["HIPO: glicose 69", "HIPO: glicose 70"]);
    }

    #[test]
    fn jump_or_startup_below_sends_only_the_worst() {
        assert_eq!(run(&[65, 75, 85]), ["HIPO: glicose 65"]);
    }

    #[test]
    fn slower_crossing_of_90_still_notifies_after_a_fast_drop() {
        let mut alerts = Alerts::default();
        let first = alerts.update(&View::Live(live(&[(5, 115), (0, 104)])), now()).unwrap();
        let second = alerts.update(&View::Live(flat(90)), now()).unwrap();
        assert_eq!((first.title.as_str(), second.title.as_str()), ("Glicose 104: queda rápida", "Glicose 90: chegou a 90"));
    }

    #[test]
    fn only_hypo_sounds_and_it_repeats_while_low() {
        let mut alerts = Alerts::default();
        let low = View::Live(flat(66));
        assert!(alerts.update(&low, now()).unwrap().sound);
        assert!(alerts.update(&low, now() + TimeDelta::minutes(9)).is_none());
        assert!(alerts.update(&low, now() + TimeDelta::minutes(10)).unwrap().sound);
        assert!(!Alerts::default().update(&View::Live(flat(85)), now()).unwrap().sound);
    }

    #[test]
    fn no_data_notifies_once_after_three_polls_and_again_after_recovering() {
        let mut alerts = Alerts::default();
        let lost = evaluate(&readings(&[(20, 65)]), None, now());
        let mut poll = |v: &View| alerts.update(v, now());
        assert!(poll(&lost).is_none() && poll(&lost).is_none());
        assert!(poll(&lost).unwrap().body.contains("65 mg/dL há 20 min"));
        assert!(poll(&lost).is_none());
        poll(&View::Live(flat(120)));
        assert!(poll(&lost).is_none() && poll(&lost).is_none() && poll(&lost).is_some());
    }

    #[test]
    fn forecast_matches_the_dashboard() {
        // Same cases as internal/web/page_test.go.
        let f = live(&[(15, 130), (0, 100)]).forecast.unwrap();
        assert_eq!((f.mgdl, f.low_at), (70.0, Some(now() + TimeDelta::minutes(15))));
        let f = live(&[(15, 100), (0, 160)]).forecast.unwrap();
        assert_eq!((f.mgdl, f.low_at, f.high_at), (400.0, None, Some(now() + TimeDelta::minutes(5))));
    }

    #[test]
    fn parses_the_api_response() {
        let json = r#"[{"ts":"2026-10-31T14:03:00Z","mgdl":114,"source":"librelinkup","trend":"SingleDown"},
                       {"ts":"2026-10-31T14:04:00Z","mgdl":112,"source":"librelinkup"}]"#;
        let r: Vec<Reading> = serde_json::from_str(json).unwrap();
        assert_eq!((r[0].trend, r[1].trend, r[1].mgdl), (Some(Trend::FallingFast), None, 112));
    }
}
