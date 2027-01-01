//! Menu-bar tray: a localised, live-updating status menu.
//!
//! On macOS the icon is a monochrome template glyph (adapts to the light/dark
//! menu bar), elsewhere the app icon. The menu shows the unread count and the
//! last sync and offers quick actions. It is rebuilt after every sync and on
//! language change.

use crate::db;
use crate::notify;
use crate::state::AppState;
use crate::window;
use chrono::{Local, NaiveDateTime};
use tauri::image::Image;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};

const TRAY_ID: &str = "papr-tray";
#[cfg(target_os = "macos")]
const ICON: &[u8] = include_bytes!("../icons/tray.png");
/// Only macOS recolours the black template glyph; on a dark Windows taskbar it
/// is invisible.
#[cfg(not(target_os = "macos"))]
const ICON: &[u8] = include_bytes!("../icons/32x32.png");

/// A stored UTC timestamp as local time. Not "5 minutes ago": the menu is only
/// rebuilt after a sync or a read, so an elapsed time would freeze.
fn local_time(stored: &str) -> String {
    match NaiveDateTime::parse_from_str(stored, "%Y-%m-%d %H:%M:%S") {
        Ok(utc) => utc
            .and_utc()
            .with_timezone(&Local)
            .format("%m-%d %H:%M")
            .to_string(),
        Err(_) => stored.to_string(),
    }
}

struct Labels {
    unread: String,
    synced: String,
    open: &'static str,
    refresh: &'static str,
    mark_all: &'static str,
    settings: &'static str,
    quit: &'static str,
}

fn labels(lang: &str, unread: i64, last: Option<&str>) -> Labels {
    let unread_line = match lang {
        "zh" => {
            if unread > 0 {
                format!("{unread} 篇未读")
            } else {
                "暂无未读".into()
            }
        }
        "ja" => {
            if unread > 0 {
                format!("未読 {unread} 件")
            } else {
                "未読なし".into()
            }
        }
        _ => {
            if unread > 0 {
                format!("{unread} unread")
            } else {
                "No unread articles".into()
            }
        }
    };
    let synced_line = match (lang, last.map(local_time)) {
        ("zh", Some(t)) => format!("上次同步：{t}"),
        ("zh", None) => "尚未同步".into(),
        ("ja", Some(t)) => format!("最終同期：{t}"),
        ("ja", None) => "未同期".into(),
        (_, Some(t)) => format!("Last sync {t}"),
        (_, None) => "Never synced".into(),
    };
    let (open, refresh, mark_all, settings, quit) = match lang {
        "zh" => (
            "打开 Papr",
            "立即刷新全部",
            "全部标为已读",
            "设置…",
            "退出 Papr",
        ),
        "ja" => (
            "Papr を開く",
            "今すぐすべて更新",
            "すべて既読にする",
            "設定…",
            "Papr を終了",
        ),
        _ => (
            "Open Papr",
            "Refresh All Now",
            "Mark All as Read",
            "Settings…",
            "Quit Papr",
        ),
    };
    Labels {
        unread: unread_line,
        synced: synced_line,
        open,
        refresh,
        mark_all,
        settings,
        quit,
    }
}

fn build_menu(
    app: &AppHandle,
    lang: &str,
    unread: i64,
    last: Option<&str>,
) -> tauri::Result<Menu<Wry>> {
    let l = labels(lang, unread, last);
    // The two status lines are disabled — they are read-only labels.
    let status = MenuItem::with_id(app, "tray_unread", &l.unread, false, None::<&str>)?;
    let synced = MenuItem::with_id(app, "tray_synced", &l.synced, false, None::<&str>)?;
    let open = MenuItem::with_id(app, "tray_open", l.open, true, None::<&str>)?;
    let refresh = MenuItem::with_id(app, "tray_refresh", l.refresh, true, None::<&str>)?;
    let mark = MenuItem::with_id(app, "tray_markall", l.mark_all, true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "tray_settings", l.settings, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray_quit", l.quit, true, None::<&str>)?;
    let s1 = PredefinedMenuItem::separator(app)?;
    let s2 = PredefinedMenuItem::separator(app)?;
    let s3 = PredefinedMenuItem::separator(app)?;
    let s4 = PredefinedMenuItem::separator(app)?;
    Menu::with_items(
        app,
        &[
            &status, &synced, &s1, &open, &s2, &refresh, &mark, &s3, &settings, &s4,
            &quit,
        ],
    )
}

/// Windows shows neither a tray title nor a badge, so the count goes here.
fn tooltip(lang: &str, unread: i64) -> String {
    format!("Papr · {}", labels(lang, unread, None).unread)
}

fn handle_event(app: &AppHandle, event: MenuEvent) {
    match event.id.as_ref() {
        "tray_open" => window::show(app),
        "tray_refresh" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                match crate::sync::run_if_connected(&app).await {
                    Ok(true) => {
                        let _ = app.emit("feeds-updated", 0);
                        notify::update_badge(&app).await;
                        refresh(&app).await;
                    }
                    Ok(false) => {}
                    Err(e) => log::warn!("tray FreshRSS sync failed: {e}"),
                }
            });
        }
        "tray_markall" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let (n, connected) = {
                    let state = app.state::<AppState>();
                    let conn = state.db.lock().await;
                    let connected = db::is_freshrss_connected(&conn);
                    let n = db::mark_all_read(&conn, connected).unwrap_or(0);
                    (n, connected)
                };
                if connected && n > 0 {
                    crate::sync::trigger_soon(app.clone());
                }
                let _ = app.emit("feeds-updated", 0);
                notify::update_badge(&app).await;
                refresh(&app).await;
            });
        }
        "tray_settings" => {
            if !window::exists(app) {
                app.state::<AppState>().request_settings();
            }
            window::show(app);
            let _ = app.emit("tray-open-settings", ());
        }
        "tray_quit" => app.exit(0),
        _ => {}
    }
}

/// Install the tray icon at startup. `lang`, `unread` and `last` are read from
/// the database by the caller (the connection is not yet behind the mutex).
pub fn build(
    app: &AppHandle,
    lang: &str,
    unread: i64,
    last: Option<&str>,
) -> tauri::Result<()> {
    let menu = build_menu(app, lang, unread, last)?;
    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(Image::from_bytes(ICON)?)
        .icon_as_template(true)
        .tooltip(tooltip(lang, unread))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(handle_event)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                window::show(tray.app_handle());
            }
        })
        .build(app)?;
    if unread > 0 {
        let _ = tray.set_title(Some(unread.to_string()));
    }
    Ok(())
}

/// Rebuild the tray menu and menu-bar count from the current database state.
/// Called after refreshes, mark-all-read, data clears and language changes.
pub async fn refresh(app: &AppHandle) {
    let (lang, unread, last) = {
        let state = app.state::<AppState>();
        let conn = state.read().await;
        (
            db::get_setting(&conn, "language")
                .ok()
                .flatten()
                .unwrap_or_default(),
            db::count_unread(&conn).unwrap_or(0),
            db::last_sync(&conn).ok().flatten(),
        )
    };
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok(menu) = build_menu(app, &lang, unread, last.as_deref()) {
        let _ = tray.set_menu(Some(menu));
    }
    let _ = tray.set_tooltip(Some(tooltip(&lang, unread)));
    let _ = tray.set_title(if unread > 0 {
        Some(unread.to_string())
    } else {
        None
    });
}
