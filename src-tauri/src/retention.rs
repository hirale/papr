//! Deletes read articles past the age chosen in Settings (`retention_days`)
//! and gives the freed space back to the disk.

use crate::state::AppState;
use crate::{db, window};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// Deleting one article also rewrites the search index, so a batch is kept
/// small: a click on "mark as read" waits for the writer connection.
const BATCH: usize = 50;
const PAUSE: Duration = Duration::from_millis(50);

#[derive(Default)]
pub struct Retention {
    last_run: Option<(Instant, i64)>,
    compact_due: bool,
}

impl Retention {
    /// Called about once a minute. Cleans once a day, and soon after the
    /// setting was changed.
    pub async fn tick(&mut self, app: &AppHandle) {
        let days = {
            let state = app.state::<AppState>();
            let conn = state.read().await;
            db::retention_days(&conn)
        };
        if let Some(days) = days.filter(|d| self.is_due(*d)) {
            self.last_run = Some((Instant::now(), days));
            match blocking(app, move |app| clean(app, days)).await {
                Ok(0) => {}
                Ok(n) => log::info!("retention: deleted {n} articles older than {days} days"),
                Err(e) => log::warn!("retention: {e}"),
            }
            self.compact_due = true;
        }
        // Compacting blocks every write for up to half a minute.
        if self.compact_due && !window::exists(app) {
            self.compact_due = false;
            let compacted = blocking(app, |app| {
                let state = app.state::<AppState>();
                let conn = state.db.blocking_lock();
                db::compact_if_wasteful(&conn).map_err(|e| e.to_string())
            });
            if let Err(e) = compacted.await {
                log::warn!("retention: compacting failed: {e}");
            }
        }
    }

    fn is_due(&self, days: i64) -> bool {
        self.last_run
            .is_none_or(|(at, last_days)| last_days != days || at.elapsed() >= EVERY)
    }
}

async fn blocking<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || work(&app))
        .await
        .map_err(|e| e.to_string())?
}

fn clean(app: &AppHandle, days: i64) -> Result<usize, String> {
    let state = app.state::<AppState>();
    let ids = db::expired_articles(&state.db.blocking_lock(), days).map_err(|e| e.to_string())?;
    let mut deleted = 0;
    for batch in ids.chunks(BATCH) {
        {
            let conn = state.db.blocking_lock();
            // The setting may have been changed back while this runs.
            if db::retention_days(&conn) != Some(days) {
                break;
            }
            deleted += db::delete_expired(&conn, batch, days).map_err(|e| e.to_string())?;
        }
        std::thread::sleep(PAUSE);
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_at_once_then_daily_and_after_a_changed_setting() {
        let mut r = Retention::default();
        assert!(r.is_due(30));
        r.last_run = Some((Instant::now(), 30));
        assert!(!r.is_due(30));
        assert!(r.is_due(7));
        r.last_run = Instant::now().checked_sub(EVERY).map(|at| (at, 30));
        assert!(r.is_due(30));
    }
}
