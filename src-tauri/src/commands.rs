//! Tauri command surface — the typed IPC boundary the React frontend calls.
//! All SQL is delegated to `db`; commands only orchestrate.

use crate::db;
use crate::error::AppResult;
use crate::models::*;
use crate::state::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

// ─────────────────────────── articles ───────────────────────────

#[tauri::command]
pub async fn list_feeds(state: State<'_, AppState>) -> AppResult<Vec<Feed>> {
    let conn = state.read().await;
    db::list_feeds(&conn)
}

#[tauri::command]
pub async fn list_unread(
    state: State<'_, AppState>,
    limit: i64,
    offset: i64,
) -> AppResult<Vec<ArticleSummary>> {
    let conn = state.read().await;
    db::list_unread(&conn, limit, offset)
}

#[tauri::command]
pub async fn get_article(state: State<'_, AppState>, id: i64) -> AppResult<ArticleDetail> {
    let conn = state.read().await;
    db::get_article(&conn, id)
}

/// Queue a read/starred change for FreshRSS, but only when a server is linked.
/// Returns whether a queued change was written, so callers can schedule a
/// debounced background sync without doing remote work on every local toggle.
fn enqueue_if_connected(conn: &rusqlite::Connection, id: i64, field: &str, value: bool) -> bool {
    if !db::is_freshrss_connected(conn) {
        return false;
    }
    match db::enqueue_sync(conn, id, field, value) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("sync: enqueue {field}={value} for article {id} failed: {e}");
            false
        }
    }
}

/// Refresh the two unread surfaces — the Dock badge and the menu-bar tray —
/// after an operation that changed the unread count.
async fn refresh_unread_surfaces(app: &AppHandle) {
    crate::notify::update_badge(app).await;
    crate::tray::refresh(app).await;
}

#[tauri::command]
pub async fn mark_read(app: AppHandle, id: i64, read: bool) -> AppResult<()> {
    let queued = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().await;
        db::set_read(&conn, id, read)?;
        enqueue_if_connected(&conn, id, "read", read)
    };
    if queued {
        crate::sync::trigger_soon(app.clone());
    }
    refresh_unread_surfaces(&app).await;
    Ok(())
}

#[tauri::command]
pub async fn mark_all_read(app: AppHandle) -> AppResult<usize> {
    let (n, connected) = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().await;
        let connected = db::is_freshrss_connected(&conn);
        (db::mark_all_read(&conn, connected)?, connected)
    };
    if connected && n > 0 {
        crate::sync::trigger_soon(app.clone());
    }
    let _ = app.emit("feeds-updated", 0);
    refresh_unread_surfaces(&app).await;
    Ok(n)
}

// ─────────────────────────── settings ───────────────────────────

#[tauri::command]
pub async fn get_setting(state: State<'_, AppState>, key: String) -> AppResult<Option<String>> {
    let conn = state.read().await;
    db::get_setting(&conn, &key)
}

#[tauri::command]
pub async fn set_setting(state: State<'_, AppState>, key: String, value: String) -> AppResult<()> {
    let conn = state.db.lock().await;
    db::set_setting(&conn, &key, &value)
}

// ─────────────────────────── FreshRSS sync ───────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshRssStatus {
    connected: bool,
    url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshRssSyncResult {
    reconciled_articles: usize,
    new_articles: usize,
    remote_unread_articles: usize,
    matched_unread_articles: usize,
    skipped_unread_articles: usize,
    skipped_unread_no_stream: usize,
    skipped_unread_no_feed: usize,
    skipped_unread_no_identity: usize,
}

#[tauri::command]
pub async fn freshrss_connect(
    app: AppHandle,
    url: String,
    username: String,
    password: String,
) -> AppResult<()> {
    crate::sync::connect(&app, &url, &username, &password, None).await
}

#[tauri::command]
pub async fn freshrss_disconnect(app: AppHandle) -> AppResult<()> {
    crate::sync::disconnect(&app).await
}

#[tauri::command]
pub async fn freshrss_status(app: AppHandle) -> AppResult<FreshRssStatus> {
    let url = crate::sync::connected_url(&app).await?.map(|(url, _)| url);
    Ok(FreshRssStatus {
        connected: url.is_some(),
        url,
    })
}

/// Run a FreshRSS sync now. Remote unread articles are imported from the
/// GReader content stream, so this does not block on a full local feed crawl.
#[tauri::command]
pub async fn freshrss_sync(app: AppHandle) -> AppResult<FreshRssSyncResult> {
    let stats = crate::sync::sync_now(&app).await?;
    let _ = app.emit("feeds-updated", 0);
    refresh_unread_surfaces(&app).await;
    Ok(FreshRssSyncResult {
        reconciled_articles: stats.reconciled_articles,
        new_articles: stats.imported_articles,
        remote_unread_articles: stats.remote_unread_articles,
        matched_unread_articles: stats.matched_unread_articles,
        skipped_unread_articles: stats.skipped_unread_articles,
        skipped_unread_no_stream: stats.skipped_unread_no_stream,
        skipped_unread_no_feed: stats.skipped_unread_no_feed,
        skipped_unread_no_identity: stats.skipped_unread_no_identity,
    })
}

/// Rebuild the tray menu — used after a language change.
#[tauri::command]
pub async fn refresh_tray(app: AppHandle) -> AppResult<()> {
    crate::tray::refresh(&app).await;
    Ok(())
}

/// Whether the tray asked for Settings while the window did not exist. Clears
/// the request.
#[tauri::command]
pub async fn take_settings_request(state: State<'_, AppState>) -> AppResult<bool> {
    Ok(state.take_settings_request())
}
