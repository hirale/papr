//! The Dock unread badge.

use crate::db;
use crate::db::setting_flag as flag;
use crate::state::AppState;
use tauri::{AppHandle, Manager};

/// Refresh the Dock badge to the unread count (or clear it when disabled).
pub async fn update_badge(app: &AppHandle) {
    let count = {
        let state = app.state::<AppState>();
        let conn = state.read().await;
        if !flag(&conn, "notify_badge", true) {
            0
        } else {
            db::count_unread(&conn).unwrap_or(0)
        }
    };
    if let Some(win) = app.get_window(crate::window::MAIN) {
        let _ = win.set_badge_count(if count > 0 { Some(count) } else { None });
    }
}
