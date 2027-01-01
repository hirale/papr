//! Papr — a local-first RSS reader. Tauri application entry point: opens the
//! database, wires shared state, installs the macOS tray, and starts the
//! background refresh scheduler.

mod commands;
mod db;
mod error;
mod ingestion;
mod models;
mod notify;
mod retention;
mod sanitize;
mod state;
mod sync;
mod tray;
mod window;

use state::AppState;
use std::fs;
use tauri::{Manager, RunEvent, WindowEvent};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

/// Number of read-only connections in the UI query pool.
const READ_POOL_SIZE: usize = 4;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        // Must be the first plugin: a second start ends here.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            window::show(app)
        }))
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ));

    builder
        .setup(|app| {
            // ── Database ──────────────────────────────────────────────
            let data_dir = app.path().app_data_dir().expect("resolve app data dir");
            fs::create_dir_all(&data_dir).ok();
            let db_path = data_dir.join("papr.db");
            let conn = db::open(&db_path).expect("open database");
            // A small pool of read-only connections for UI queries — under WAL
            // they run concurrently with the writer, so the interface stays
            // responsive while a background refresh is writing.
            let readers: Vec<_> = (0..READ_POOL_SIZE)
                .map(|_| db::open_reader(&db_path).expect("open reader connection"))
                .collect();
            // The HTTP client honours the persisted proxy / timeout settings.
            let http = ingestion::fetch::build_client_from_settings(&conn);
            // Snapshot the state the tray menu needs (read before the
            // connection moves behind the async mutex).
            let lang = db::get_setting(&conn, "language")
                .ok()
                .flatten()
                .unwrap_or_default();
            let unread = db::count_unread(&conn).unwrap_or(0);
            let last_sync = db::last_sync(&conn).ok().flatten();
            // The persisted UI theme, mirrored from the frontend store. Used
            // just below to paint the native window in the matching colour
            // before the webview's first frame.
            let theme = db::get_setting(&conn, "theme").ok().flatten();

            app.manage(AppState::new(conn, readers, http));

            // ── Themed launch background ──────────────────────────────
            // `tauri.conf.json` hardcodes a light window background, so a
            // dark-theme user would see a brief light flash in the gap
            // between window creation and the webview's first paint. Repaint
            // the window in the saved theme's colour here in `setup` — which
            // runs before that first frame — so the launch is flash-free.
            // (The frontend re-asserts this on every theme change.)
            if theme.as_deref() == Some("dark") {
                if let Some(win) = app.get_webview_window(window::MAIN) {
                    let _ = win.set_background_color(Some(window::DARK_BACKGROUND));
                }
            }

            // ── Menu-bar tray (keeps the app resident for refreshes) ──
            tray::build(app.handle(), &lang, unread, last_sync.as_deref())?;

            // ── Background refresh scheduler ──────────────────────────
            ingestion::scheduler::spawn_scheduler(app.handle().clone());

            // Reflect the current unread count on the Dock badge at launch.
            let badge_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                notify::update_badge(&badge_handle).await;
            });

            // ── One-time card-thumbnail backfill ──────────────────────
            // Articles ingested before the body-image fallback have no
            // thumbnail even when their HTML embeds one. Adopt that first
            // image once, for existing rows. The HTML parse is heavy, so it
            // runs on a blocking thread against a throwaway reader; only the
            // quick UPDATE batch takes the writer lock.
            let bf_handle = app.handle().clone();
            let bf_db_path = db_path.clone();
            tauri::async_runtime::spawn(async move {
                let updates = tauri::async_runtime::spawn_blocking(move || {
                    let conn = db::open_reader(&bf_db_path).ok()?;
                    if db::get_setting(&conn, "card_image_backfill")
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        return None;
                    }
                    Some(db::card_image_backfill_scan(&conn).unwrap_or_default())
                })
                .await
                .ok()
                .flatten();
                let Some(updates) = updates else { return };
                let state = bf_handle.state::<AppState>();
                let conn = state.db.lock().await;
                let _ = db::apply_card_images(&conn, &updates);
                let _ = db::set_setting(&conn, "card_image_backfill", "1");
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_feeds,
            commands::list_unread,
            commands::get_article,
            commands::mark_read,
            commands::mark_all_read,
            commands::get_setting,
            commands::set_setting,
            commands::freshrss_connect,
            commands::freshrss_disconnect,
            commands::freshrss_status,
            commands::freshrss_sync,
            commands::refresh_tray,
            commands::take_settings_request,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Papr")
        .run(|app, event| match event {
            // The last window was closed: stay in the tray and keep syncing.
            // "Quit" in the tray calls `exit(0)`, which carries a code.
            RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            // The plugin writes its file only on exit, which a Windows
            // shutdown never reaches.
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } if label == window::MAIN => {
                let _ = app.save_window_state(StateFlags::all());
            }
            _ => {}
        });
}
