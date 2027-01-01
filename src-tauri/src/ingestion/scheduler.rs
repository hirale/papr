//! The background FreshRSS sync loop.

use crate::db;
use crate::state::AppState;
use crate::{notify, retention::Retention, sync, tray};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// Read the refresh interval (minutes) from settings, defaulting to 30.
///
/// Clamped to `[5, 525_600]` (5 minutes … one year — the "auto-refresh off"
/// sentinel the Settings panel writes): the lower bound matches the slider
/// minimum, the upper one keeps `mins * 60` well clear of `u64` overflow even
/// if a corrupt out-of-range value is stored.
async fn refresh_interval_minutes(app: &AppHandle) -> u64 {
    let state = app.state::<AppState>();
    let conn = state.db.lock().await;
    db::get_setting(&conn, "refresh_interval_min")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|m| *m >= 5)
        .map(|m| m.min(525_600))
        .unwrap_or(30)
}

/// Longest single `sleep` the scheduler will take between two wake-ups. The
/// configured interval can be hours (or the ~1-year "off" sentinel), but
/// sleeping that whole span in one call freezes the *next* refresh on the
/// interval that was current when the sleep began: shortening the interval —
/// or toggling auto-refresh back on — would not take effect until the old,
/// possibly year-long, sleep finally elapsed. So the wait is sliced: the loop
/// re-reads the interval at most this often and refreshes as soon as enough
/// total time has accumulated, making an interval change land within one slice.
const SCHEDULER_SLICE: Duration = Duration::from_secs(60);

/// Spawn the background refresh loop. The app must stay resident (tray) for
/// this to run — macOS does not execute the process after the app is quit.
pub fn spawn_scheduler(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        let mut retention = Retention::default();
        loop {
            match sync::run_if_connected(&app).await {
                Ok(true) => {
                    let _ = app.emit("feeds-updated", 0);
                    notify::update_badge(&app).await;
                    tray::refresh(&app).await;
                }
                Ok(false) => {}
                Err(e) => log::warn!("scheduled FreshRSS sync failed: {e}"),
            }
            // Wait for the configured interval, but in short slices so a
            // changed interval is picked up promptly instead of only after
            // the previous (stale) interval's full sleep would have ended.
            let mut waited = Duration::ZERO;
            loop {
                retention.tick(&app).await;
                let target = Duration::from_secs(refresh_interval_minutes(&app).await * 60);
                if waited >= target {
                    break;
                }
                let slice = (target - waited).min(SCHEDULER_SLICE);
                tokio::time::sleep(slice).await;
                waited += slice;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::SCHEDULER_SLICE;
    use std::time::Duration;

    /// Mirror of the sliced-wait loop in `spawn_scheduler`: returns how long
    /// the scheduler actually sleeps when the interval reported on each slice
    /// boundary is given by `interval_at`. Pure, so the wait policy is
    /// testable without the Tauri runtime or a real clock.
    fn waited_until_due(interval_at: impl Fn(Duration) -> Duration) -> Duration {
        let mut waited = Duration::ZERO;
        loop {
            let target = interval_at(waited);
            if waited >= target {
                return waited;
            }
            let slice = (target - waited).min(SCHEDULER_SLICE);
            waited += slice;
        }
    }

    #[test]
    fn waits_the_full_interval_when_it_is_stable() {
        // A steady 30-minute interval is honoured exactly.
        let thirty_min = Duration::from_secs(30 * 60);
        assert_eq!(waited_until_due(|_| thirty_min), thirty_min);
    }

    #[test]
    fn a_shortened_interval_is_picked_up_within_one_slice() {
        // The loop starts waiting on a 2-hour interval, then the interval is
        // cut to 5 minutes. The refresh must fire shortly after 5 minutes —
        // not hours later — so the wait lands within one slice of the new
        // interval, never on the stale 2-hour figure.
        let five_min = Duration::from_secs(5 * 60);
        let two_hours = Duration::from_secs(2 * 60 * 60);
        let waited = waited_until_due(|elapsed| {
            if elapsed >= five_min {
                five_min
            } else {
                two_hours
            }
        });
        assert!(waited >= five_min, "fired before the new interval: {waited:?}");
        assert!(
            waited < five_min + SCHEDULER_SLICE,
            "stale interval delayed the refresh: {waited:?}",
        );
    }

    #[test]
    fn re_enabling_after_the_off_sentinel_does_not_strand_for_a_year() {
        // Auto-refresh is off (the ~1-year sentinel), then re-enabled to 15
        // minutes mid-wait. The refresh must still fire near 15 minutes.
        let fifteen_min = Duration::from_secs(15 * 60);
        let one_year = Duration::from_secs(525_600 * 60);
        let waited = waited_until_due(|elapsed| {
            if elapsed >= fifteen_min {
                fifteen_min
            } else {
                one_year
            }
        });
        assert!(waited >= fifteen_min);
        assert!(waited < fifteen_min + SCHEDULER_SLICE);
    }
}
