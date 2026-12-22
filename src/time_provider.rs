use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc, Weekday};
use chrono_tz::Tz;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Provides both wall-clock time and `CLOCK_MONOTONIC` seconds,
/// supporting `MOCK_TIME` and `MOCK_MONOTONIC_SPEED` for deterministic testing.
#[derive(Clone)]
pub struct TimeProvider {
    inner: Arc<Mutex<TimeState>>,
}

struct TimeState {
    real_monotonic_start_ns: u128,
    real_wall_start_sec: i64,
    mock_wall_base_sec: Option<i64>,
    mock_wall_mono_anchor_ns: u128,
    mock_monotonic_speed: f64,
    manual_monotonic_offset_sec: u64,
    manual_wall_offset_sec: i64,
}

fn raw_clock_monotonic_ns() -> u128 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc == 0 {
        (ts.tv_sec as u128) * 1_000_000_000u128 + (ts.tv_nsec as u128)
    } else {
        0
    }
}

fn raw_wall_clock_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Default for TimeProvider {
    fn default() -> Self {
        Self::from_env()
    }
}

impl TimeProvider {
    pub fn from_env() -> Self {
        let mock_wall_base_sec = std::env::var("MOCK_TIME")
            .ok()
            .and_then(|v| v.parse::<i64>().ok());
        let mock_monotonic_speed = std::env::var("MOCK_MONOTONIC_SPEED")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(1.0)
            .max(0.0);

        let mono_start = raw_clock_monotonic_ns();
        Self {
            inner: Arc::new(Mutex::new(TimeState {
                real_monotonic_start_ns: mono_start,
                real_wall_start_sec: raw_wall_clock_sec(),
                mock_wall_base_sec,
                mock_wall_mono_anchor_ns: mono_start,
                mock_monotonic_speed,
                manual_monotonic_offset_sec: 0,
                manual_wall_offset_sec: 0,
            })),
        }
    }

    pub fn new_mock(initial_wall_sec: i64, monotonic_speed: f64) -> Self {
        let mono_start = raw_clock_monotonic_ns();
        Self {
            inner: Arc::new(Mutex::new(TimeState {
                real_monotonic_start_ns: mono_start,
                real_wall_start_sec: raw_wall_clock_sec(),
                mock_wall_base_sec: Some(initial_wall_sec),
                mock_wall_mono_anchor_ns: mono_start,
                mock_monotonic_speed: monotonic_speed.max(0.0),
                manual_monotonic_offset_sec: 0,
                manual_wall_offset_sec: 0,
            })),
        }
    }

    /// Returns true when running with a mocked wall clock or non-1x monotonic speed (tests / dev mode).
    pub fn is_mock(&self) -> bool {
        let st = self.inner.lock().unwrap();
        st.mock_wall_base_sec.is_some() || (st.mock_monotonic_speed - 1.0).abs() > f64::EPSILON
    }

    /// Returns monotonic seconds (pauses during system suspend on Linux via `CLOCK_MONOTONIC`).
    pub fn monotonic_secs(&self) -> u64 {
        let st = self.inner.lock().unwrap();
        let now_ns = raw_clock_monotonic_ns();
        let delta_ns = now_ns.saturating_sub(st.real_monotonic_start_ns);
        let scaled_secs = ((delta_ns as f64) / 1_000_000_000.0 * st.mock_monotonic_speed) as u64;
        scaled_secs + st.manual_monotonic_offset_sec
    }

    /// Returns current Unix epoch timestamp in seconds.
    pub fn wall_clock_secs(&self) -> i64 {
        let st = self.inner.lock().unwrap();
        if let Some(base) = st.mock_wall_base_sec {
            let now_ns = raw_clock_monotonic_ns();
            let delta_ns = now_ns.saturating_sub(st.mock_wall_mono_anchor_ns);
            let scaled_secs =
                ((delta_ns as f64) / 1_000_000_000.0 * st.mock_monotonic_speed) as i64;
            base + scaled_secs + st.manual_wall_offset_sec
        } else {
            let _ = st.real_wall_start_sec;
            raw_wall_clock_sec() + st.manual_wall_offset_sec
        }
    }

    /// Advances both wall clock and monotonic clock in tests/dev mode.
    pub fn advance(&self, wall_delta_sec: i64, monotonic_delta_sec: u64) {
        let mut st = self.inner.lock().unwrap();
        st.manual_wall_offset_sec += wall_delta_sec;
        st.manual_monotonic_offset_sec += monotonic_delta_sec;
    }

    /// Sets the wall-clock time explicitly (used by `POST /api/sync-time` or tests).
    ///
    /// In real-clock mode (`mock_wall_base_sec.is_none()`), keeps wall-clock reads anchored to
    /// `SystemTime::now()` (`CLOCK_REALTIME`) via an offset rather than switching onto
    /// `CLOCK_MONOTONIC`, so wall-clock time keeps advancing accurately across Linux sleep/suspend
    /// while `monotonic_secs()` stays strictly monotonic and never resets.
    pub fn set_wall_clock_secs(&self, new_epoch_sec: i64) {
        let mut st = self.inner.lock().unwrap();
        if st.mock_wall_base_sec.is_some() {
            st.mock_wall_base_sec = Some(new_epoch_sec);
            st.mock_wall_mono_anchor_ns = raw_clock_monotonic_ns();
            st.manual_wall_offset_sec = 0;
        } else {
            let now_real = raw_wall_clock_sec();
            st.real_wall_start_sec = now_real;
            st.manual_wall_offset_sec = new_epoch_sec.saturating_sub(now_real);
        }
    }

    /// Converts current wall-clock time to local date/time components in the given IANA timezone.
    pub fn local_now(&self, tz_name: &str) -> LocalTimeInfo {
        let epoch = self.wall_clock_secs();
        local_time_from_epoch(epoch, tz_name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTimeInfo {
    pub epoch_secs: i64,
    pub date_str: String,
    pub date: NaiveDate,
    pub weekday: Weekday,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub minutes_since_midnight: u32,
    pub seconds_since_midnight: u32,
}

pub fn parse_timezone(tz_name: &str) -> Tz {
    tz_name.parse::<Tz>().unwrap_or(chrono_tz::UTC)
}

pub fn local_time_from_epoch(epoch_secs: i64, tz_name: &str) -> LocalTimeInfo {
    let tz = parse_timezone(tz_name);
    let utc_dt = DateTime::<Utc>::from_timestamp(epoch_secs, 0)
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap());
    let local_dt = utc_dt.with_timezone(&tz);
    let date = local_dt.date_naive();
    let hour = local_dt.hour();
    let minute = local_dt.minute();
    let second = local_dt.second();

    LocalTimeInfo {
        epoch_secs,
        date_str: format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()),
        date,
        weekday: local_dt.weekday(),
        hour,
        minute,
        second,
        minutes_since_midnight: hour * 60 + minute,
        seconds_since_midnight: hour * 3600 + minute * 60 + second,
    }
}

/// Parses an `"HH:MM"` string into minutes since midnight (`0..1440`).
pub fn parse_hhmm_to_minutes(hhmm: &str) -> Option<u32> {
    let parts: Vec<&str> = hhmm.trim().split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    let h = parts[0].parse::<u32>().ok()?;
    let m = parts[1].parse::<u32>().ok()?;
    if h >= 24 || m >= 60 {
        return None;
    }
    Some(h * 60 + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_set_wall_clock_real_mode_stays_on_realtime_and_preserves_monotonic() {
        let mono_start = raw_clock_monotonic_ns();
        let tp = TimeProvider {
            inner: Arc::new(Mutex::new(TimeState {
                real_monotonic_start_ns: mono_start,
                real_wall_start_sec: raw_wall_clock_sec(),
                mock_wall_base_sec: None,
                mock_wall_mono_anchor_ns: mono_start,
                mock_monotonic_speed: 1.0,
                manual_monotonic_offset_sec: 120,
                manual_wall_offset_sec: 0,
            })),
        };

        let mono_before = tp.monotonic_secs();
        assert!(mono_before >= 120);

        let target = raw_wall_clock_sec() + 3600;
        tp.set_wall_clock_secs(target);

        // Must stay on CLOCK_REALTIME (mock_wall_base_sec stays None) so suspend does not freeze wall clock
        assert!(tp.inner.lock().unwrap().mock_wall_base_sec.is_none());
        let actual = tp.wall_clock_secs();
        assert!((actual - target).abs() <= 1, "actual={} target={}", actual, target);

        // Monotonic counter must never jump backwards
        assert!(tp.monotonic_secs() >= mono_before);
    }

    #[test]
    fn test_set_wall_clock_mock_mode_updates_wall_without_resetting_monotonic() {
        let tp = TimeProvider::new_mock(1_700_000_000, 1.0);
        tp.advance(0, 300);
        let mono_before = tp.monotonic_secs();
        assert!(mono_before >= 300);

        tp.set_wall_clock_secs(1_795_014_000);
        let actual = tp.wall_clock_secs();
        assert!((actual - 1_795_014_000).abs() <= 1);
        assert!(tp.monotonic_secs() >= mono_before);
    }
}
