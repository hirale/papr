//! The main window's life cycle. Closing it destroys the window together with
//! its WebView2 processes; the tray icon or a second start builds it again.

use crate::db;
use crate::state::AppState;
use tauri::window::Color;
use tauri::{AppHandle, Manager, WebviewWindowBuilder};

pub const MAIN: &str = "main";

/// `--paper` of the dark theme in styles.css.
pub const DARK_BACKGROUND: Color = Color(0x12, 0x12, 0x12, 0xFF);

/// Whether the main window exists. Ask for the window, not the webview window:
/// Tauri reports no webview window while the reader's embedded browser is open
/// as a second webview inside it.
pub fn exists(app: &AppHandle) -> bool {
    app.get_window(MAIN).is_some()
}

/// Bring the main window to the front, building it first if it was closed.
pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    // Building a window inside an event handler deadlocks on Windows.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = build(&app).await {
            log::error!("could not build the main window: {e}");
        }
    });
}

async fn build(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    // Two quick clicks on the tray must not build two windows.
    let _guard = state.window_build_lock.lock().await;
    if exists(app) {
        return Ok(());
    }
    let dark = {
        let conn = state.read().await;
        db::get_setting(&conn, "theme").ok().flatten().as_deref() == Some("dark")
    };
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN)
        .ok_or(tauri::Error::WindowNotFound)?;
    let mut builder = WebviewWindowBuilder::from_config(app, config)?;
    if dark {
        builder = builder.background_color(DARK_BACKGROUND);
    }
    builder.build()?.set_focus()
}
