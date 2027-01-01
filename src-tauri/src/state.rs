//! Shared application state, registered via `Builder::manage` and injected into
//! commands as `tauri::State<AppState>`.

use reqwest::Client;
use rusqlite::Connection;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Mutex;

pub struct AppState {
    /// The writer SQLite connection, guarded by an async mutex. All mutations
    /// and the background scheduler hold this exclusively; access is short and
    /// synchronous, so the lock is never held across `.await`.
    pub db: Mutex<Connection>,
    /// A small pool of read-only connections for UI queries. Under WAL these
    /// run concurrently with the writer (and each other), so the interface
    /// stays responsive while a background refresh is writing.
    readers: Vec<Mutex<Connection>>,
    /// Round-robin cursor into `readers`, so concurrent reads spread across
    /// the pool instead of contending on one connection.
    next_reader: AtomicUsize,
    /// Shared HTTP client (connection pooling).
    http: Client,
    /// Held for the duration of a sync run. Manual, refresh-triggered, and
    /// queued near-real-time syncs all share the same remote queue, so they
    /// must not drain it concurrently. This covers the full HTTP+DB sync flow;
    /// it is not the DB lock itself.
    pub sync_lock: Mutex<()>,
    /// Held while the main window is being built.
    pub window_build_lock: Mutex<()>,
    /// "Settings…" was chosen in the tray while there was no window to receive
    /// the event; the page asks for it once it has loaded.
    settings_requested: AtomicBool,
}

impl AppState {
    /// Build the shared state. `readers` must be non-empty.
    pub fn new(db: Connection, readers: Vec<Connection>, http: Client) -> Self {
        assert!(!readers.is_empty(), "read pool must have at least one connection");
        Self {
            db: Mutex::new(db),
            readers: readers.into_iter().map(Mutex::new).collect(),
            next_reader: AtomicUsize::new(0),
            http,
            sync_lock: Mutex::new(()),
            window_build_lock: Mutex::new(()),
            settings_requested: AtomicBool::new(false),
        }
    }

    pub fn request_settings(&self) {
        self.settings_requested.store(true, Ordering::Release);
    }

    pub fn take_settings_request(&self) -> bool {
        self.settings_requested.swap(false, Ordering::AcqRel)
    }

    /// Acquire a read-only connection from the pool (round-robin). Use this for
    /// every UI query; reserve `db` for writes so reads never block on the
    /// background refresh.
    pub async fn read(&self) -> tokio::sync::MutexGuard<'_, Connection> {
        let i = self.next_reader.fetch_add(1, Ordering::Relaxed) % self.readers.len();
        self.readers[i].lock().await
    }

    pub fn http(&self) -> Client {
        self.http.clone()
    }
}
