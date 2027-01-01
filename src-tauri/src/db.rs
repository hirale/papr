//! SQLite data layer. One file holds feeds, articles, FTS5 index and settings.
//! All SQL lives here; commands call typed functions, never raw SQL.

use crate::error::{AppError, AppResult};
use crate::models::*;
use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{Migrations, M};
use std::path::Path;
use std::sync::LazyLock;

/// Append-only schema migrations. Never edit a shipped migration — add a new one.
static MIGRATIONS: LazyLock<Migrations> = LazyLock::new(|| {
    Migrations::new(vec![
        M::up(
            r#"
        CREATE TABLE folders (
            id        INTEGER PRIMARY KEY,
            name      TEXT NOT NULL,
            position  INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE feeds (
            id              INTEGER PRIMARY KEY,
            feed_url        TEXT NOT NULL UNIQUE,
            site_url        TEXT,
            title           TEXT NOT NULL,
            description     TEXT,
            favicon_url     TEXT,
            folder_id       INTEGER REFERENCES folders(id) ON DELETE SET NULL,
            source_type     TEXT NOT NULL DEFAULT 'rss',
            etag            TEXT,
            last_modified   TEXT,
            last_fetched_at TEXT,
            fetch_error     TEXT,
            created_at      TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE TABLE articles (
            id            INTEGER PRIMARY KEY,
            feed_id       INTEGER NOT NULL REFERENCES feeds(id) ON DELETE CASCADE,
            guid          TEXT NOT NULL,
            url           TEXT,
            title         TEXT NOT NULL,
            author        TEXT,
            summary       TEXT,
            content_html  TEXT,
            extracted_html TEXT,
            body_text     TEXT NOT NULL DEFAULT '',
            image_url     TEXT,
            ai_summary    TEXT,
            published_at  TEXT,
            fetched_at    TEXT NOT NULL DEFAULT (datetime('now')),
            is_read       INTEGER NOT NULL DEFAULT 0,
            is_starred    INTEGER NOT NULL DEFAULT 0,
            read_later    INTEGER NOT NULL DEFAULT 0,
            UNIQUE(feed_id, guid)
        );

        CREATE INDEX idx_articles_feed      ON articles(feed_id);
        CREATE INDEX idx_articles_published ON articles(published_at DESC);
        CREATE INDEX idx_articles_unread    ON articles(is_read) WHERE is_read = 0;

        CREATE TABLE enclosures (
            id         INTEGER PRIMARY KEY,
            article_id INTEGER NOT NULL REFERENCES articles(id) ON DELETE CASCADE,
            url        TEXT NOT NULL,
            mime_type  TEXT,
            length     INTEGER
        );
        CREATE INDEX idx_enclosures_article ON enclosures(article_id);

        CREATE VIRTUAL TABLE articles_fts USING fts5(
            title, body, tokenize = 'porter unicode61'
        );

        -- Keep the FTS index in sync on delete; inserts are handled in code so
        -- that read-state updates do not trigger needless re-indexing.
        CREATE TRIGGER articles_fts_ad AFTER DELETE ON articles BEGIN
            DELETE FROM articles_fts WHERE rowid = old.id;
        END;

        CREATE TABLE settings (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        "#,
        ),
        // v2 — placeholder. An earlier sqlite-vec semantic-search schema was
        // removed; this keeps the version count aligned for databases that
        // already applied it. Search is keyword-only (FTS5).
        M::up("-- semantic search removed; search is FTS5 keyword-only"),
        // v3 — sync support: a remote item id per article plus a small queue
        // of local read/starred changes still to push to the sync server.
        M::up(
            r#"
            ALTER TABLE articles ADD COLUMN remote_id TEXT;
            CREATE TABLE sync_queue (
                article_id INTEGER NOT NULL REFERENCES articles(id) ON DELETE CASCADE,
                field      TEXT NOT NULL,
                value      INTEGER NOT NULL,
                PRIMARY KEY (article_id, field)
            );
            "#,
        ),
        // v4 — article tags: a flat label set plus an article↔tag join table.
        M::up(
            r#"
            CREATE TABLE tags (
                id        INTEGER PRIMARY KEY,
                name      TEXT NOT NULL UNIQUE,
                color     TEXT NOT NULL DEFAULT 'clay',
                position  INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE article_tags (
                article_id INTEGER NOT NULL REFERENCES articles(id) ON DELETE CASCADE,
                tag_id     INTEGER NOT NULL REFERENCES tags(id)     ON DELETE CASCADE,
                PRIMARY KEY (article_id, tag_id)
            );
            CREATE INDEX idx_article_tags_tag ON article_tags(tag_id);
            "#,
        ),
        // v5 — filter rules: keyword matches applied to incoming articles to
        // auto-skip noise, or auto mark-read / star them, at ingestion time.
        M::up(
            r#"
            CREATE TABLE rules (
                id         INTEGER PRIMARY KEY,
                name       TEXT NOT NULL,
                enabled    INTEGER NOT NULL DEFAULT 1,
                feed_id    INTEGER REFERENCES feeds(id) ON DELETE CASCADE,
                field      TEXT NOT NULL DEFAULT 'title',
                query      TEXT NOT NULL,
                action     TEXT NOT NULL DEFAULT 'skip',
                position   INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            "#,
        ),
        // v6 — index over the effective article date the list sorts by,
        // COALESCE(published_at, fetched_at), so a dateless entry sorts by
        // when it was fetched instead of sinking below every dated article.
        // (Superseded by v12, which rebuilds this index over a `datetime()`-
        // normalised expression — see that migration for why.)
        M::up(
            "CREATE INDEX idx_articles_sort
             ON articles(COALESCE(published_at, fetched_at) DESC, id DESC);",
        ),
        // v7 — every date ordering now sorts on the effective date and uses
        // idx_articles_sort, so the original published_at-only index is dead
        // weight on each insert. Drop it.
        M::up("DROP INDEX idx_articles_published;"),
        // v8 — partial indexes mirroring idx_articles_unread for the other
        // two smart-view flags, so the Starred / Read-later sidebar counts
        // and list queries use a tiny index instead of a full table scan.
        M::up(
            "CREATE INDEX idx_articles_starred
                 ON articles(is_starred) WHERE is_starred = 1;
             CREATE INDEX idx_articles_readlater
                 ON articles(read_later) WHERE read_later = 1;",
        ),
        // v9 — index the article URL. FreshRSS reconciliation matches remote
        // items to local articles by URL (up to ~1000 lookups per sync) and
        // the dedup check tests URL existence per inserted article; both
        // full-scanned the table without this.
        M::up("CREATE INDEX idx_articles_url ON articles(url);"),
        // v10 — email-newsletter sources (feature F5). A newsletter is a
        // normal `feeds` row (source_type = 'newsletter') so it lists,
        // searches and retains like an RSS feed; this side-table holds the
        // IMAP connection details, keyed 1:1 by feed_id and cascade-deleted
        // with the feed. The app-password is stored in plaintext, the same
        // way FreshRSS sync credentials live in the `settings` table — the
        // database never leaves the user's machine.
        M::up(
            r#"
            CREATE TABLE newsletter_sources (
                feed_id   INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE,
                host      TEXT NOT NULL,
                port      INTEGER NOT NULL DEFAULT 993,
                username  TEXT NOT NULL,
                password  TEXT NOT NULL,
                folder    TEXT NOT NULL DEFAULT 'INBOX'
            );
            "#,
        ),
        // v11 — highlights / annotations layer (feature F7). Each highlight
        // pins a span of an article's rendered plain text. `text_offset` is
        // the character offset of the quote, and `prefix` / `suffix` carry a
        // short context window for robust re-anchoring when the rendered text
        // shifts (e.g. after full-text extraction replaces a feed snippet).
        // `note` is an optional user annotation; `color` is a palette key.
        M::up(
            r#"
            CREATE TABLE highlights (
                id          INTEGER PRIMARY KEY,
                article_id  INTEGER NOT NULL REFERENCES articles(id) ON DELETE CASCADE,
                quote       TEXT NOT NULL,
                prefix      TEXT NOT NULL DEFAULT '',
                suffix      TEXT NOT NULL DEFAULT '',
                text_offset INTEGER NOT NULL DEFAULT 0,
                color       TEXT NOT NULL DEFAULT 'yellow',
                note        TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE INDEX idx_highlights_article ON highlights(article_id);
            "#,
        ),
        // v12 — rebuild the article-sort index over the *normalised* effective
        // date. `published_at` is RFC 3339 (`2024-01-15T10:30:00+00:00`, the
        // `T`-separated form `to_rfc3339` writes) while `fetched_at` uses
        // SQLite's space-separated form (`2024-01-15 10:30:00`). The old index
        // (v6) ordered on the *raw* `COALESCE(published_at, fetched_at)`, so a
        // string `<` compared the two formats byte-for-byte — and the `T`
        // (0x54) sorts after a space (0x20), making a dated article look up to
        // a day newer than a same-instant dateless one. A list mixing both
        // kinds of rows then came out subtly out of chronological order.
        //
        // Wrapping the effective date in `datetime()` parses both formats to
        // one canonical representation. The ORDER BY clauses are wrapped to
        // match (see `list_articles` / `digest_source` / `preview_rule`); an
        // index on the raw column can't serve a `datetime()`-wrapped sort, so
        // the index expression must be wrapped identically for the planner to
        // keep using it (verified with EXPLAIN QUERY PLAN — no temp B-tree).
        M::up(
            "DROP INDEX idx_articles_sort;
             CREATE INDEX idx_articles_sort
                 ON articles(datetime(COALESCE(published_at, fetched_at)) DESC,
                             id DESC);",
        ),
        // v13 — mark feeds whose title the user has set by hand. A refresh
        // pulls the feed document's own `<title>` and `update_feed_meta`
        // `COALESCE`s it over the stored one, which silently reverted a
        // manual rename on the very next poll. This flag lets `update_feed_meta`
        // leave a user-named feed's title alone while still refreshing every
        // other piece of feed metadata.
        M::up("ALTER TABLE feeds ADD COLUMN custom_title INTEGER NOT NULL DEFAULT 0;"),
        // v14 — cache a translated copy of the article body. `translated_lang`
        // records the target language the cache was produced for, so a later
        // change to the translation-target setting is detected as a cache miss.
        M::up(
            "ALTER TABLE articles ADD COLUMN translated_html TEXT;
             ALTER TABLE articles ADD COLUMN translated_lang TEXT;",
        ),
        // v15 — durable FreshRSS subscription mutations. The queue stores
        // feed_url rather than feed_id so an unsubscribe survives the local feed
        // delete it was created by. Latest action wins per URL; retry metadata
        // lets repeated remote failures stop looping forever.
        M::up(
            r#"
            CREATE TABLE freshrss_feed_sync_queue (
                feed_url   TEXT PRIMARY KEY,
                action     TEXT NOT NULL CHECK(action IN ('subscribe', 'unsubscribe')),
                attempts   INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                terminal   INTEGER NOT NULL DEFAULT 0,
                queued_at  TEXT NOT NULL DEFAULT (datetime('now'))
            );
            "#,
        ),
    ])
});

/// Open the writer connection: run migrations and set the write-side pragmas.
/// WAL mode is persisted in the database header, so reader connections opened
/// afterwards inherit it automatically.
pub fn open(path: &Path) -> AppResult<Connection> {
    let mut conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    MIGRATIONS.to_latest(&mut conn)?;
    Ok(conn)
}

/// Open a read-only connection for the UI query pool. Under WAL these run
/// concurrently with the writer, so interface reads never block on a
/// background refresh. `query_only` is a safety net against an accidental
/// write on a pooled reader. Must be called after `open` has migrated.
pub fn open_reader(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

// ─────────────────────────── folders ───────────────────────────

/// Create a folder, or return the existing one when a folder with the same
/// name (case-insensitively) is already present: `folders.name` carries no
/// `UNIQUE` constraint, so without this guard "Tech" and "tech" could coexist.
pub fn create_folder(conn: &Connection, name: &str) -> AppResult<i64> {
    // Trim first: " Tech " would otherwise miss the existing "Tech" below.
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::code("emptyFolderName"));
    }
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM folders WHERE name = ?1 COLLATE NOCASE",
            params![name],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO folders(name, position) VALUES (?1, (SELECT COALESCE(MAX(position),0)+1 FROM folders))",
        params![name],
    )?;
    Ok(conn.last_insert_rowid())
}

// ─────────────────────────── feeds ───────────────────────────

pub fn find_feed_by_url(conn: &Connection, url: &str) -> AppResult<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM feeds WHERE feed_url = ?1",
            params![url],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn insert_feed(
    conn: &Connection,
    feed_url: &str,
    site_url: Option<&str>,
    title: &str,
    description: Option<&str>,
    source_type: SourceType,
    folder_id: Option<i64>,
) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO feeds(feed_url, site_url, title, description, source_type, folder_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            feed_url,
            site_url,
            title,
            description,
            source_type.as_str(),
            folder_id
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn list_feeds(conn: &Connection) -> AppResult<Vec<Feed>> {
    let mut stmt = conn.prepare(
        "SELECT f.id, f.feed_url, f.site_url, f.title, f.description, f.favicon_url,
                f.folder_id, f.source_type, f.last_fetched_at, f.fetch_error,
                (SELECT COUNT(*) FROM articles a WHERE a.feed_id = f.id AND a.is_read = 0)
         FROM feeds f ORDER BY f.title COLLATE NOCASE",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Feed {
                id: r.get(0)?,
                feed_url: r.get(1)?,
                site_url: r.get(2)?,
                title: r.get(3)?,
                description: r.get(4)?,
                favicon_url: r.get(5)?,
                folder_id: r.get(6)?,
                source_type: r.get(7)?,
                last_fetched_at: r.get(8)?,
                fetch_error: r.get(9)?,
                unread_count: r.get(10)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Resolve a folder name to its id, creating the folder when absent.
pub fn folder_id_by_name(conn: &Connection, name: &str) -> AppResult<i64> {
    create_folder(conn, name)
}

pub fn move_feed(conn: &Connection, id: i64, folder_id: Option<i64>) -> AppResult<()> {
    conn.execute(
        "UPDATE feeds SET folder_id = ?2 WHERE id = ?1",
        params![id, folder_id],
    )?;
    Ok(())
}

// ─────────────────────────── articles ───────────────────────────

/// A parsed article ready for insertion.
pub struct NewArticle {
    pub guid: String,
    pub url: Option<String>,
    pub title: String,
    pub author: Option<String>,
    pub summary: Option<String>,
    pub content_html: Option<String>,
    pub body_text: String,
    pub image_url: Option<String>,
    pub published_at: Option<String>,
    pub enclosures: Vec<Enclosure>,
}

/// Insert an article if it is new (by feed_id + guid).
pub fn upsert_article(conn: &Connection, feed_id: i64, a: &NewArticle) -> AppResult<()> {
    // The article row, its FTS index entry, and its enclosures must land
    // together — a partial insert leaves an unsearchable or enclosure-less
    // article. Wrap them in a transaction so a mid-loop failure rolls back.
    let tx = conn.unchecked_transaction()?;
    let n = tx.execute(
        "INSERT INTO articles
            (feed_id, guid, url, title, author, summary, content_html, body_text,
             image_url, published_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(feed_id, guid) DO NOTHING",
        params![
            feed_id,
            a.guid,
            a.url,
            a.title,
            a.author,
            a.summary,
            a.content_html,
            a.body_text,
            a.image_url,
            a.published_at
        ],
    )?;
    if n == 0 {
        return Ok(());
    }
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO articles_fts(rowid, title, body) VALUES (?1, ?2, ?3)",
        params![id, a.title, a.body_text],
    )?;
    for e in &a.enclosures {
        tx.execute(
            "INSERT INTO enclosures(article_id, url, mime_type, length) VALUES (?1,?2,?3,?4)",
            params![id, e.url, e.mime_type, e.length],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// One page of the unread queue, oldest article first.
///
/// Sorts by the effective date, COALESCE(published_at, fetched_at). The two
/// columns use different textual formats (`published_at` RFC 3339 with a `T`,
/// `fetched_at` with a space), so a raw string compare mis-orders a list mixing
/// both; `datetime()` normalises them. Backed by `idx_articles_sort`, an
/// expression index over the same wrapped expression (v12).
pub fn list_unread(conn: &Connection, limit: i64, offset: i64) -> AppResult<Vec<ArticleSummary>> {
    let mut stmt = conn.prepare(
        "SELECT a.id, a.feed_id, f.title, f.source_type, a.title, a.author,
                substr(a.body_text,1,280), a.image_url, a.url, a.published_at, a.is_read
         FROM articles a JOIN feeds f ON f.id = a.feed_id
         WHERE a.is_read = 0
         ORDER BY datetime(COALESCE(a.published_at, a.fetched_at)) ASC, a.id ASC
         LIMIT ?1 OFFSET ?2",
    )?;
    let rows = stmt
        .query_map(params![limit, offset], |r| {
            Ok(ArticleSummary {
                id: r.get(0)?,
                feed_id: r.get(1)?,
                feed_title: r.get(2)?,
                source_type: r.get(3)?,
                title: r.get(4)?,
                author: r.get(5)?,
                snippet: r.get(6)?,
                image_url: r.get(7)?,
                url: r.get(8)?,
                published_at: r.get(9)?,
                is_read: r.get(10)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Scan stored articles that have no thumbnail but whose body HTML embeds an
/// image, returning the `(id, image_url)` pairs to adopt. Reads only — paired
/// with `apply_card_images` so the caller can run this heavy parse on a reader
/// connection and the quick writes under the writer lock. One-time: feeds
/// ingested after the body-image fallback shipped already store this at parse.
pub fn card_image_backfill_scan(conn: &Connection) -> AppResult<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, content_html FROM articles
         WHERE image_url IS NULL AND content_html IS NOT NULL AND content_html <> ''",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, html) = row?;
        if let Some(img) = crate::sanitize::first_image(&html) {
            out.push((id, img));
        }
    }
    Ok(out)
}

/// Persist the `(id, image_url)` pairs found by `card_image_backfill_scan`,
/// in a single transaction.
pub fn apply_card_images(conn: &Connection, updates: &[(i64, String)]) -> AppResult<()> {
    let tx = conn.unchecked_transaction()?;
    for (id, img) in updates {
        tx.execute(
            "UPDATE articles SET image_url = ?2 WHERE id = ?1",
            params![id, img],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn get_article(conn: &Connection, id: i64) -> AppResult<ArticleDetail> {
    let mut detail = conn.query_row(
        "SELECT a.id, a.feed_id, f.title, f.source_type, a.title, a.author, a.url,
                a.content_html, a.image_url, a.published_at, a.is_read
         FROM articles a JOIN feeds f ON f.id = a.feed_id WHERE a.id = ?1",
        params![id],
        |r| {
            Ok(ArticleDetail {
                id: r.get(0)?,
                feed_id: r.get(1)?,
                feed_title: r.get(2)?,
                source_type: r.get(3)?,
                title: r.get(4)?,
                author: r.get(5)?,
                url: r.get(6)?,
                content_html: r.get(7)?,
                image_url: r.get(8)?,
                published_at: r.get(9)?,
                is_read: r.get(10)?,
                enclosures: Vec::new(),
            })
        },
    )?;
    let mut stmt =
        conn.prepare("SELECT url, mime_type, length FROM enclosures WHERE article_id = ?1")?;
    detail.enclosures = stmt
        .query_map(params![id], |r| {
            Ok(Enclosure {
                url: r.get(0)?,
                mime_type: r.get(1)?,
                length: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(detail)
}

pub fn set_read(conn: &Connection, id: i64, read: bool) -> AppResult<()> {
    conn.execute(
        "UPDATE articles SET is_read = ?2 WHERE id = ?1",
        params![id, read],
    )?;
    Ok(())
}

/// Mark every article as read. When `enqueue_sync` is set, the read change is
/// also queued for the sync server: otherwise a bulk mark-all-read never
/// reaches FreshRSS and the next pull silently reverts it.
pub fn mark_all_read(conn: &Connection, enqueue_sync: bool) -> AppResult<usize> {
    // Queue + flip together: the sync-queue rows and the is_read change must
    // commit atomically, or a mid-way failure leaves the queue claiming a
    // read state the articles never reached. Queue *before* flipping so the
    // `is_read = 0` filter still matches; the SELECT's WHERE also
    // disambiguates the ON CONFLICT clause.
    //
    // Articles are queued regardless of whether they already carry a
    // `remote_id`: freshly fetched items have none until a pull matches them
    // by URL, and "mark all read" is most often run right after a refresh on
    // exactly those items. `pushable_sync_entries` defers any entry whose article
    // still lacks a remote id, so the change pushes on the sync after the id
    // is assigned — mirroring the single-article `enqueue_sync` path. The old
    // `remote_id IS NOT NULL` filter here silently dropped those changes.
    let tx = conn.unchecked_transaction()?;
    if enqueue_sync {
        tx.execute(
            "INSERT INTO sync_queue(article_id, field, value)
             SELECT id, 'read', 1 FROM articles WHERE is_read = 0
             ON CONFLICT(article_id, field) DO UPDATE SET value = 1",
            [],
        )?;
    }
    let n = tx.execute("UPDATE articles SET is_read = 1 WHERE is_read = 0", [])?;
    tx.commit()?;
    Ok(n)
}

// ─────────────────────────── retention ───────────────────────────

/// What may be deleted once it is older than `?1` (a `-N days` modifier).
/// `published_at` is RFC 3339 and `fetched_at` uses SQLite's own format, so
/// both go through `datetime()`: compared as text, `T` sorts after a space.
///
/// An article with a read state still to be pushed stays. One without a remote
/// id does not count: FreshRSS does not know it, so its entry never leaves the
/// queue.
const EXPIRED: &str = "is_read = 1 AND is_starred = 0 AND read_later = 0
     AND NOT EXISTS (SELECT 1 FROM highlights h WHERE h.article_id = articles.id)
     AND (remote_id IS NULL
          OR NOT EXISTS (SELECT 1 FROM sync_queue q WHERE q.article_id = articles.id))
     AND datetime(COALESCE(datetime(published_at), fetched_at)) < datetime('now', ?1)";

/// The age in days after which read articles are deleted. `None` keeps them
/// forever, which is also the answer to a missing or meaningless setting: a
/// window of 0 days would delete every read article.
pub fn retention_days(conn: &Connection) -> Option<i64> {
    get_setting(conn, "retention_days")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .filter(|days| *days > 0)
}

pub fn expired_articles(conn: &Connection, days: i64) -> AppResult<Vec<i64>> {
    let mut stmt = conn.prepare(&format!("SELECT id FROM articles WHERE {EXPIRED}"))?;
    let ids = stmt
        .query_map([format!("-{days} days")], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// Delete those of `ids` that are still expired; returns how many.
pub fn delete_expired(conn: &Connection, ids: &[i64], days: i64) -> AppResult<usize> {
    let age = format!("-{days} days");
    let tx = conn.unchecked_transaction()?;
    let mut deleted = 0;
    {
        let mut stmt =
            tx.prepare_cached(&format!("DELETE FROM articles WHERE id = ?2 AND {EXPIRED}"))?;
        for id in ids {
            deleted += stmt.execute(params![age, id])?;
        }
    }
    tx.commit()?;
    Ok(deleted)
}

/// Rewrite the file without its free pages once they make up a quarter of it.
/// Must run outside a transaction.
pub fn compact_if_wasteful(conn: &Connection) -> AppResult<bool> {
    let pragma = |name| conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0));
    if pragma("freelist_count")? * 4 < pragma("page_count")? {
        return Ok(false);
    }
    conn.execute_batch("VACUUM")?;
    // VACUUM writes the whole new file through the WAL, which keeps its size.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(true)
}

/// Whether a FreshRSS server is currently linked (a non-empty URL is stored).
pub fn is_freshrss_connected(conn: &Connection) -> bool {
    match get_setting(conn, "freshrss_url") {
        Ok(Some(url)) => !url.trim().is_empty(),
        Ok(None) => false,
        Err(e) => {
            log::warn!("sync: reading freshrss_url failed: {e}");
            false
        }
    }
}

// ─────────────────────────── settings ───────────────────────────

pub fn get_setting(conn: &Connection, key: &str) -> AppResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Read a setting as a boolean flag — `"1"` and `"true"` are true, anything
/// else (including a missing key) falls back to `default`.
pub fn setting_flag(conn: &Connection, key: &str, default: bool) -> bool {
    get_setting(conn, key)
        .ok()
        .flatten()
        .map(|v| v == "1" || v == "true")
        .unwrap_or(default)
}

pub fn count_unread(conn: &Connection) -> AppResult<i64> {
    Ok(
        conn.query_row("SELECT COUNT(*) FROM articles WHERE is_read = 0", [], |r| {
            r.get(0)
        })?,
    )
}

/// When the last complete sync ended (UTC, `YYYY-MM-DD HH:MM:SS`), if any.
pub fn last_sync(conn: &Connection) -> AppResult<Option<String>> {
    get_setting(conn, "last_sync_at")
}

pub fn record_sync(conn: &Connection) -> AppResult<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES ('last_sync_at', datetime('now'))
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [],
    )?;
    Ok(())
}

// ─────────────────────────── sync ───────────────────────────

pub const FRESHRSS_FEED_ACTION_SUBSCRIBE: &str = "subscribe";
pub const FRESHRSS_FEED_ACTION_UNSUBSCRIBE: &str = "unsubscribe";
pub const FRESHRSS_FEED_SYNC_MAX_ATTEMPTS: i64 = 5;

/// Local article id for a given source URL — used to reconcile remote state.
pub fn article_id_by_url(conn: &Connection, url: &str) -> AppResult<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM articles WHERE url = ?1 LIMIT 1",
            params![url],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn article_id_by_feed_guid(
    conn: &Connection,
    feed_id: i64,
    guid: &str,
) -> AppResult<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM articles WHERE feed_id = ?1 AND guid = ?2 LIMIT 1",
            params![feed_id, guid],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn set_remote_id(conn: &Connection, article_id: i64, remote_id: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE articles
         SET remote_id = ?2
         WHERE id = ?1 AND (remote_id IS NULL OR remote_id <> ?2)",
        params![article_id, remote_id],
    )?;
    Ok(())
}

pub fn article_sync_state(conn: &Connection, article_id: i64) -> AppResult<(bool, bool)> {
    Ok(conn.query_row(
        "SELECT is_read, is_starred FROM articles WHERE id = ?1",
        params![article_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Apply remote read/starred state to a local article. Returns true only when
/// the stored state actually changed.
pub fn set_sync_state(
    conn: &Connection,
    article_id: i64,
    read: bool,
    starred: bool,
) -> AppResult<bool> {
    let changed = conn.execute(
        "UPDATE articles
         SET is_read = ?2, is_starred = ?3
         WHERE id = ?1 AND (is_read <> ?2 OR is_starred <> ?3)",
        params![article_id, read, starred],
    )?;
    Ok(changed > 0)
}

/// Queue a local read/starred change to push on the next sync.
pub fn enqueue_sync(conn: &Connection, article_id: i64, field: &str, value: bool) -> AppResult<()> {
    conn.execute(
        "INSERT INTO sync_queue(article_id, field, value) VALUES (?1, ?2, ?3)
         ON CONFLICT(article_id, field) DO UPDATE SET value = excluded.value",
        params![article_id, field, value],
    )?;
    Ok(())
}

/// Article ids that still carry un-pushed local changes — their state must not
/// be overwritten by a pull until the change has been sent.
pub fn pending_sync_article_ids(conn: &Connection) -> AppResult<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT DISTINCT article_id FROM sync_queue")?;
    let ids = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// One queued change that can be pushed to the server.
pub struct SyncEntry {
    pub article_id: i64,
    pub remote_id: String,
    pub field: String,
    pub value: bool,
}

/// Queue entries whose article already has a remote id; the rest wait for a
/// pull to assign one. The rows stay queued until `complete_sync`, so quitting
/// in the middle of a push repeats it on the next start instead of losing it.
pub fn pushable_sync_entries(conn: &Connection) -> AppResult<Vec<SyncEntry>> {
    let mut stmt = conn.prepare(
        "SELECT q.article_id, a.remote_id, q.field, q.value
         FROM sync_queue q JOIN articles a ON a.id = q.article_id
         WHERE a.remote_id IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(SyncEntry {
                article_id: r.get(0)?,
                remote_id: r.get(1)?,
                field: r.get(2)?,
                value: r.get::<_, i64>(3)? != 0,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// Remove an entry the server has accepted. Matching on the pushed value keeps
/// a newer, opposite edit made while the request was in flight.
pub fn complete_sync(conn: &Connection, entry: &SyncEntry) -> AppResult<()> {
    conn.execute(
        "DELETE FROM sync_queue WHERE article_id = ?1 AND field = ?2 AND value = ?3",
        params![entry.article_id, entry.field, entry.value],
    )?;
    Ok(())
}

/// Whether FreshRSS subscription mutations should be queued. Nothing in the
/// interface adds or deletes feeds any more, so only the tests still queue
/// them; the sync code goes on pushing rows an older version left behind.
#[cfg(test)]
pub fn is_freshrss_subscription_sync_enabled(conn: &Connection) -> bool {
    let connected = match get_setting(conn, "freshrss_url") {
        Ok(Some(url)) => !url.trim().is_empty(),
        Ok(None) => false,
        Err(e) => {
            log::warn!("sync: reading freshrss_url failed: {e}");
            false
        }
    };
    if !connected {
        return false;
    }
    match get_setting(conn, "freshrss_provider") {
        Ok(provider) => !matches!(provider.as_deref(), Some("miniflux")),
        Err(e) => {
            log::warn!("sync: reading freshrss_provider failed: {e}");
            false
        }
    }
}

#[cfg(test)]
fn enqueue_freshrss_feed_sync(conn: &Connection, feed_url: &str, action: &str) -> AppResult<()> {
    if !matches!(
        action,
        FRESHRSS_FEED_ACTION_SUBSCRIBE | FRESHRSS_FEED_ACTION_UNSUBSCRIBE
    ) {
        return Err(AppError::other(format!(
            "invalid FreshRSS feed sync action: {action}"
        )));
    }
    conn.execute(
        "INSERT INTO freshrss_feed_sync_queue(feed_url, action, attempts, last_error, terminal)
         VALUES (?1, ?2, 0, NULL, 0)
         ON CONFLICT(feed_url) DO UPDATE SET
             action = excluded.action,
             attempts = CASE
                 WHEN freshrss_feed_sync_queue.action != excluded.action
                      OR freshrss_feed_sync_queue.terminal != 0 THEN 0
                 ELSE freshrss_feed_sync_queue.attempts
             END,
             terminal = CASE
                 WHEN freshrss_feed_sync_queue.action != excluded.action
                      OR freshrss_feed_sync_queue.terminal != 0 THEN 0
                 ELSE freshrss_feed_sync_queue.terminal
             END,
             last_error = CASE
                 WHEN freshrss_feed_sync_queue.action != excluded.action
                      OR freshrss_feed_sync_queue.terminal != 0 THEN NULL
                 ELSE freshrss_feed_sync_queue.last_error
             END,
             queued_at = CASE
                 WHEN freshrss_feed_sync_queue.action != excluded.action
                      OR freshrss_feed_sync_queue.terminal != 0 THEN datetime('now')
                 ELSE freshrss_feed_sync_queue.queued_at
             END",
        params![feed_url, action],
    )?;
    Ok(())
}

#[cfg(test)]
pub fn enqueue_freshrss_subscribe_if_connected(
    conn: &Connection,
    feed_url: &str,
) -> AppResult<bool> {
    if !is_freshrss_subscription_sync_enabled(conn) {
        return Ok(false);
    }
    enqueue_freshrss_feed_sync(conn, feed_url, FRESHRSS_FEED_ACTION_SUBSCRIBE)?;
    Ok(true)
}

#[cfg(test)]
pub fn enqueue_freshrss_unsubscribe_if_connected(
    conn: &Connection,
    feed_url: &str,
) -> AppResult<bool> {
    if !is_freshrss_subscription_sync_enabled(conn) {
        return Ok(false);
    }
    enqueue_freshrss_feed_sync(conn, feed_url, FRESHRSS_FEED_ACTION_UNSUBSCRIBE)?;
    Ok(true)
}

pub struct FreshrssFeedSyncEntry {
    pub feed_url: String,
    pub action: String,
}

pub fn freshrss_feed_sync_entries(
    conn: &Connection,
    limit: usize,
) -> AppResult<Vec<FreshrssFeedSyncEntry>> {
    let mut stmt = conn.prepare(
        "SELECT feed_url, action
         FROM freshrss_feed_sync_queue
         WHERE terminal = 0
         ORDER BY attempts, queued_at, feed_url
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], |r| {
            Ok(FreshrssFeedSyncEntry {
                feed_url: r.get(0)?,
                action: r.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn clear_freshrss_feed_sync_entry(
    conn: &Connection,
    feed_url: &str,
    action: &str,
) -> AppResult<()> {
    conn.execute(
        "DELETE FROM freshrss_feed_sync_queue WHERE feed_url = ?1 AND action = ?2",
        params![feed_url, action],
    )?;
    Ok(())
}

pub fn clear_freshrss_feed_sync_queue(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM freshrss_feed_sync_queue", [])?;
    Ok(())
}

pub fn mark_freshrss_feed_sync_failure(
    conn: &Connection,
    feed_url: &str,
    action: &str,
    error: &str,
) -> AppResult<bool> {
    let changed = conn.execute(
        "UPDATE freshrss_feed_sync_queue
         SET attempts = attempts + 1,
             last_error = ?3,
             terminal = CASE
                 WHEN attempts + 1 >= ?4 THEN 1
                 ELSE terminal
             END
         WHERE feed_url = ?1 AND action = ?2",
        params![feed_url, action, error, FRESHRSS_FEED_SYNC_MAX_ATTEMPTS],
    )?;
    Ok(changed > 0)
}

pub fn has_freshrss_feed_sync_work(conn: &Connection) -> AppResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM freshrss_feed_sync_queue WHERE terminal = 0
         )",
        [],
        |r| r.get::<_, bool>(0),
    )?)
}

pub fn pending_freshrss_unsubscribe_urls(conn: &Connection) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT feed_url FROM freshrss_feed_sync_queue
         WHERE action = 'unsubscribe' AND terminal = 0",
    )?;
    let rows = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_count(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
            .unwrap()
    }

    /// An in-memory database with all migrations applied and one feed +
    /// article inserted. Returns `(conn, article_id)`.
    fn test_db() -> (Connection, i64) {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        MIGRATIONS.to_latest(&mut conn).unwrap();
        let feed_id = insert_feed(
            &conn,
            "https://example.com/feed.xml",
            None,
            "Example Feed",
            None,
            SourceType::Rss,
            None,
        )
        .unwrap();
        let article = NewArticle {
            guid: "g1".into(),
            url: Some("https://example.com/a1".into()),
            title: "An Article".into(),
            author: None,
            summary: None,
            content_html: Some("<p>body</p>".into()),
            body_text: "body".into(),
            image_url: None,
            published_at: None,
            enclosures: Vec::new(),
        };
        upsert_article(&conn, feed_id, &article).unwrap();
        let article_id: i64 = conn
            .query_row("SELECT id FROM articles", [], |r| r.get(0))
            .unwrap();
        (conn, article_id)
    }

    // ── mark_all_read sync queueing ──────────────────────────────────

    #[test]
    fn mark_all_read_queues_articles_without_a_remote_id() {
        // Freshly fetched articles carry no `remote_id` until a sync pull
        // matches them by URL. A bulk "mark all read" run right after a
        // refresh must still queue those changes so they reach the sync
        // server once the id is assigned — not silently drop them.
        let (conn, aid) = test_db();
        assert_eq!(
            conn.query_row("SELECT remote_id FROM articles WHERE id = ?1", [aid], |r| r
                .get::<_, Option<String>>(0))
                .unwrap(),
            None,
            "fixture article should start without a remote id"
        );

        let n = mark_all_read(&conn, true).unwrap();
        assert_eq!(n, 1, "the one unread article should be flipped to read");

        let queued: i64 = conn
            .query_row(
                "SELECT count(*) FROM sync_queue WHERE article_id = ?1 AND field = 'read'",
                [aid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(queued, 1, "the read change must be queued for sync");
    }

    #[test]
    fn mark_all_read_skips_sync_queue_when_not_connected() {
        // Without a sync server linked, no rows should land in the queue.
        let (conn, _aid) = test_db();
        mark_all_read(&conn, false).unwrap();
        let queued: i64 = conn
            .query_row("SELECT count(*) FROM sync_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(queued, 0);
    }

    #[test]
    fn queued_read_without_remote_id_becomes_pushable_after_remote_id_assigned() {
        // A just-fetched local article may be marked read before the next sync
        // has matched it to FreshRSS. The queue row must stay durable until
        // reconciliation writes `remote_id`, then become pushable immediately.
        let (conn, aid) = test_db();
        enqueue_sync(&conn, aid, "read", true).unwrap();

        assert!(
            pushable_sync_entries(&conn).unwrap().is_empty(),
            "rows without a remote id are not pushable yet"
        );
        let queued: i64 = conn
            .query_row("SELECT count(*) FROM sync_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(queued, 1, "the unpushable row must remain queued");

        set_remote_id(&conn, aid, "remote-1").unwrap();
        let entries = pushable_sync_entries(&conn).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].article_id, aid);
        assert_eq!(entries[0].remote_id, "remote-1");
        assert_eq!(entries[0].field, "read");
        assert!(entries[0].value);
    }

    #[test]
    fn queued_read_survives_an_interrupted_push() {
        let (conn, aid) = test_db();
        set_remote_id(&conn, aid, "remote-1").unwrap();
        enqueue_sync(&conn, aid, "read", true).unwrap();

        // Selected for a push, then the program quits before the server answers.
        drop(pushable_sync_entries(&conn).unwrap());

        let entries = pushable_sync_entries(&conn).unwrap();
        assert_eq!(entries.len(), 1, "the change must still be queued");
        complete_sync(&conn, &entries[0]).unwrap();
        assert!(pushable_sync_entries(&conn).unwrap().is_empty());
    }

    #[test]
    fn completing_a_push_keeps_a_newer_opposite_edit() {
        let (conn, aid) = test_db();
        set_remote_id(&conn, aid, "remote-1").unwrap();
        enqueue_sync(&conn, aid, "read", true).unwrap();
        let in_flight = pushable_sync_entries(&conn).unwrap();

        enqueue_sync(&conn, aid, "read", false).unwrap();
        complete_sync(&conn, &in_flight[0]).unwrap();

        let entries = pushable_sync_entries(&conn).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].value, "the later mark-unread must still be pushed");
    }

    #[test]
    fn set_remote_id_skips_noop_writes() {
        let (conn, aid) = test_db();

        set_remote_id(&conn, aid, "remote-1").unwrap();
        assert_eq!(conn.changes(), 1);

        set_remote_id(&conn, aid, "remote-1").unwrap();
        assert_eq!(conn.changes(), 0);

        set_remote_id(&conn, aid, "remote-2").unwrap();
        assert_eq!(conn.changes(), 1);
    }

    fn enable_freshrss_subscription_sync(conn: &Connection) {
        set_setting(conn, "freshrss_url", "https://rss.example.com").unwrap();
        set_setting(conn, "freshrss_provider", "freshrss").unwrap();
    }

    fn freshrss_queue_row(conn: &Connection, feed_url: &str) -> (String, i64, i64, Option<String>) {
        conn.query_row(
            "SELECT action, attempts, terminal, last_error
             FROM freshrss_feed_sync_queue WHERE feed_url = ?1",
            [feed_url],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    }

    fn freshrss_queue_queued_at(conn: &Connection, feed_url: &str) -> String {
        conn.query_row(
            "SELECT queued_at FROM freshrss_feed_sync_queue WHERE feed_url = ?1",
            [feed_url],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn freshrss_feed_queue_coalesces_to_last_action_and_resets_on_change() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";

        assert!(enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap());
        mark_freshrss_feed_sync_failure(&conn, url, FRESHRSS_FEED_ACTION_SUBSCRIBE, "temporary")
            .unwrap();
        assert_eq!(
            freshrss_queue_row(&conn, url).0,
            FRESHRSS_FEED_ACTION_SUBSCRIBE
        );
        assert_eq!(freshrss_queue_row(&conn, url).1, 1);

        assert!(enqueue_freshrss_unsubscribe_if_connected(&conn, url).unwrap());
        let row = freshrss_queue_row(&conn, url);
        assert_eq!(row.0, FRESHRSS_FEED_ACTION_UNSUBSCRIBE);
        assert_eq!(row.1, 0, "action changes reset attempts");
        assert_eq!(row.2, 0, "action changes clear terminal state");
        assert_eq!(row.3, None, "action changes clear the last error");

        assert!(enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap());
        let row = freshrss_queue_row(&conn, url);
        assert_eq!(row.0, FRESHRSS_FEED_ACTION_SUBSCRIBE);
        assert_eq!(row.1, 0);
    }

    #[test]
    fn freshrss_feed_queue_same_action_reenqueue_preserves_priority() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";

        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();
        conn.execute(
            "UPDATE freshrss_feed_sync_queue SET queued_at = '2000-01-01 00:00:00' WHERE feed_url = ?1",
            [url],
        )
        .unwrap();

        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();

        assert_eq!(freshrss_queue_queued_at(&conn, url), "2000-01-01 00:00:00");
    }

    #[test]
    fn clearing_freshrss_feed_queue_respects_the_drained_action() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";

        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();
        let drained = freshrss_feed_sync_entries(&conn, 50).unwrap();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].action, FRESHRSS_FEED_ACTION_SUBSCRIBE);

        enqueue_freshrss_unsubscribe_if_connected(&conn, url).unwrap();
        clear_freshrss_feed_sync_entry(&conn, url, &drained[0].action).unwrap();

        let row = freshrss_queue_row(&conn, url);
        assert_eq!(
            row.0, FRESHRSS_FEED_ACTION_UNSUBSCRIBE,
            "a stale successful subscribe push must not delete a newer unsubscribe intent"
        );
    }

    #[test]
    fn marking_freshrss_feed_queue_failure_respects_the_drained_action() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";

        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();
        let drained = freshrss_feed_sync_entries(&conn, 50).unwrap();
        assert_eq!(drained[0].action, FRESHRSS_FEED_ACTION_SUBSCRIBE);

        enqueue_freshrss_unsubscribe_if_connected(&conn, url).unwrap();
        assert!(!mark_freshrss_feed_sync_failure(
            &conn,
            url,
            &drained[0].action,
            "temporary failure"
        )
        .unwrap());

        let row = freshrss_queue_row(&conn, url);
        assert_eq!(row.0, FRESHRSS_FEED_ACTION_UNSUBSCRIBE);
        assert_eq!(row.1, 0, "stale failures do not consume retry attempts");
        assert_eq!(row.3, None, "stale failures do not overwrite last_error");
    }

    #[test]
    fn clear_freshrss_feed_sync_queue_removes_pending_rows_on_disconnect() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        enqueue_freshrss_subscribe_if_connected(&conn, "https://example.com/a.xml").unwrap();
        enqueue_freshrss_unsubscribe_if_connected(&conn, "https://example.com/b.xml").unwrap();

        clear_freshrss_feed_sync_queue(&conn).unwrap();

        assert!(
            !has_freshrss_feed_sync_work(&conn).unwrap(),
            "disconnect should leave no pending FreshRSS feed mutations"
        );
    }

    #[test]
    fn freshrss_feed_queue_terminal_rows_stop_automatic_retry() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";
        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();

        for _ in 0..FRESHRSS_FEED_SYNC_MAX_ATTEMPTS {
            mark_freshrss_feed_sync_failure(
                &conn,
                url,
                FRESHRSS_FEED_ACTION_SUBSCRIBE,
                "still failing",
            )
            .unwrap();
        }

        let row = freshrss_queue_row(&conn, url);
        assert_eq!(row.1, FRESHRSS_FEED_SYNC_MAX_ATTEMPTS);
        assert_eq!(row.2, 1);
        assert!(
            freshrss_feed_sync_entries(&conn, 50).unwrap().is_empty(),
            "terminal rows are no longer returned for automatic push"
        );
    }

    #[test]
    fn freshrss_feed_queue_same_action_reenqueue_resets_terminal_failure() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";
        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();

        for _ in 0..FRESHRSS_FEED_SYNC_MAX_ATTEMPTS {
            mark_freshrss_feed_sync_failure(
                &conn,
                url,
                FRESHRSS_FEED_ACTION_SUBSCRIBE,
                "still failing",
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE freshrss_feed_sync_queue SET queued_at = '2000-01-01 00:00:00' WHERE feed_url = ?1",
            [url],
        )
        .unwrap();

        enqueue_freshrss_subscribe_if_connected(&conn, url).unwrap();

        let row = freshrss_queue_row(&conn, url);
        assert_eq!(row.1, 0);
        assert_eq!(row.2, 0);
        assert_eq!(row.3, None);
        assert_ne!(freshrss_queue_queued_at(&conn, url), "2000-01-01 00:00:00");
        assert_eq!(freshrss_feed_sync_entries(&conn, 50).unwrap().len(), 1);
    }

    #[test]
    fn pending_freshrss_unsubscribe_blocks_pull_reinsert_until_terminal() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/feed.xml";
        enqueue_freshrss_unsubscribe_if_connected(&conn, url).unwrap();

        assert_eq!(pending_freshrss_unsubscribe_urls(&conn).unwrap(), vec![url]);

        for _ in 0..FRESHRSS_FEED_SYNC_MAX_ATTEMPTS {
            mark_freshrss_feed_sync_failure(
                &conn,
                url,
                FRESHRSS_FEED_ACTION_UNSUBSCRIBE,
                "still failing",
            )
            .unwrap();
        }

        assert!(
            pending_freshrss_unsubscribe_urls(&conn).unwrap().is_empty(),
            "terminal unsubscribe rows are not considered pending by the pull guard"
        );
    }

    #[test]
    fn freshrss_feed_queue_rolls_back_with_import_transaction() {
        let (conn, _) = test_db();
        enable_freshrss_subscription_sync(&conn);
        let url = "https://example.com/imported.xml";

        {
            let tx = conn.unchecked_transaction().unwrap();
            insert_feed(&tx, url, None, "Imported", None, SourceType::Rss, None).unwrap();
            enqueue_freshrss_subscribe_if_connected(&tx, url).unwrap();
            assert_eq!(
                tx.query_row(
                    "SELECT COUNT(*) FROM freshrss_feed_sync_queue WHERE feed_url = ?1",
                    [url],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap(),
                1
            );
            tx.rollback().unwrap();
        }

        let feeds: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM feeds WHERE feed_url = ?1",
                [url],
                |r| r.get(0),
            )
            .unwrap();
        let queued: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM freshrss_feed_sync_queue WHERE feed_url = ?1",
                [url],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(feeds, 0);
        assert_eq!(queued, 0);
    }

    #[test]
    fn unread_list_orders_mixed_date_formats_by_real_instant() {
        // `published_at` is RFC 3339 and `fetched_at` space-separated. As raw
        // strings '2024-01-15T10:00:00+00:00' > '2024-01-15 12:00:00' (`T` sorts
        // after a space), which would put the later article first.
        let (conn, fixture) = test_db();
        let feed_id: i64 = conn
            .query_row("SELECT feed_id FROM articles", [], |r| r.get(0))
            .unwrap();
        conn.execute("DELETE FROM articles WHERE id = ?1", [fixture])
            .unwrap();
        for (guid, published_at) in [
            ("dateless", None),
            ("dated", Some("2024-01-15T10:00:00+00:00".to_string())),
        ] {
            let article = NewArticle {
                guid: guid.into(),
                url: None,
                title: guid.into(),
                author: None,
                summary: None,
                content_html: None,
                body_text: String::new(),
                image_url: None,
                published_at,
                enclosures: Vec::new(),
            };
            upsert_article(&conn, feed_id, &article).unwrap();
        }
        conn.execute(
            "UPDATE articles SET fetched_at = '2024-01-15 12:00:00' WHERE guid = 'dateless'",
            [],
        )
        .unwrap();

        let titles: Vec<String> = list_unread(&conn, 50, 0)
            .unwrap()
            .into_iter()
            .map(|a| a.title)
            .collect();
        assert_eq!(titles, ["dated", "dateless"]);
    }

    #[test]
    fn create_folder_is_idempotent_on_name() {
        let (conn, _aid) = test_db();
        let first = create_folder(&conn, "Tech").unwrap();
        // Re-creating the same name returns the existing id, not a second row.
        assert_eq!(create_folder(&conn, "Tech").unwrap(), first);
        // Case-insensitive: "tech" resolves to the same folder as "Tech".
        assert_eq!(create_folder(&conn, "tech").unwrap(), first);
        assert_eq!(folder_count(&conn), 1);
    }

    #[test]
    fn folder_id_by_name_reuses_existing_folder_case_insensitively() {
        // OPML import attaches feeds via `folder_id_by_name`; an imported
        // folder whose name matches an existing one (in any case) must reuse
        // that folder rather than spawn a near-duplicate.
        let (conn, _aid) = test_db();
        let existing = create_folder(&conn, "News").unwrap();
        assert_eq!(folder_id_by_name(&conn, "news").unwrap(), existing);
        assert_eq!(folder_count(&conn), 1);
        // A genuinely new name still creates a folder.
        let fresh = folder_id_by_name(&conn, "Science").unwrap();
        assert_ne!(fresh, existing);
        assert_eq!(folder_count(&conn), 2);
    }

    #[test]
    fn create_folder_trims_whitespace_and_dedups_padded_names() {
        // An OPML-imported folder name carrying surrounding whitespace
        // (`<outline text=" Tech ">`) must resolve to the same folder as a
        // plain "Tech" — without the trim the `COLLATE NOCASE` lookup misses
        // it and a second, visually identical folder is spawned.
        let (conn, _aid) = test_db();
        let tech = create_folder(&conn, "Tech").unwrap();
        assert_eq!(create_folder(&conn, "  Tech  ").unwrap(), tech);
        assert_eq!(create_folder(&conn, "\tTech\n").unwrap(), tech);
        // The first creation also stores the trimmed form, not the padded one.
        let padded = create_folder(&conn, " News ").unwrap();
        let name: String = conn
            .query_row("SELECT name FROM folders WHERE id = ?1", [padded], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(name, "News");
        assert_eq!(folder_count(&conn), 2);
    }

    #[test]
    fn create_folder_rejects_an_empty_or_blank_name() {
        // An empty / whitespace-only name must be refused at the DB chokepoint:
        // `import_opml` reaches `create_folder` through `folder_id_by_name`
        // without the `PromptDialog` guard, so a blank label would otherwise
        // insert an unlabelled folder into the sidebar. No row may be created.
        let (conn, _aid) = test_db();
        for blank in ["", "   ", "\t\n"] {
            let err = create_folder(&conn, blank).unwrap_err();
            assert!(
                matches!(err, AppError::Coded("emptyFolderName")),
                "blank name {blank:?} must be rejected"
            );
        }
        assert_eq!(folder_count(&conn), 0);
    }

    // ── retention ────────────────────────────────────────────────────

    /// A read article with the given `published_at`; `sql` sets what the case
    /// is about, for instance `is_starred = 1`.
    fn read_article(conn: &Connection, guid: &str, published: Option<String>, sql: &str) -> i64 {
        let feed_id: i64 = conn
            .query_row("SELECT id FROM feeds", [], |r| r.get(0))
            .unwrap();
        let article = NewArticle {
            guid: guid.into(),
            url: None,
            title: "T".into(),
            author: None,
            summary: None,
            content_html: None,
            body_text: "body".into(),
            image_url: None,
            published_at: published,
            enclosures: Vec::new(),
        };
        upsert_article(conn, feed_id, &article).unwrap();
        conn.execute(
            &format!("UPDATE articles SET is_read = 1, {sql} WHERE guid = ?1"),
            [guid],
        )
        .unwrap();
        conn.query_row("SELECT id FROM articles WHERE guid = ?1", [guid], |r| {
            r.get(0)
        })
        .unwrap()
    }

    fn days_ago(days: i64) -> Option<String> {
        Some((chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339())
    }

    #[test]
    fn retention_deletes_only_old_read_articles_nothing_depends_on() {
        let (conn, _) = test_db();
        let old = || days_ago(31);
        let gone = [
            read_article(&conn, "old", old(), "remote_id = 'r1'"),
            read_article(&conn, "undated", None, "fetched_at = '2020-01-01 00:00:00'"),
            read_article(&conn, "never-pushable", old(), "remote_id = NULL"),
        ];
        let pending = read_article(&conn, "pending", old(), "remote_id = 'r2'");
        for id in [gone[2], pending] {
            enqueue_sync(&conn, id, "read", true).unwrap();
        }
        let highlighted = read_article(&conn, "highlighted", old(), "is_read = 1");
        conn.execute(
            "INSERT INTO highlights(article_id, quote) VALUES (?1, 'q')",
            [highlighted],
        )
        .unwrap();
        read_article(&conn, "unread", old(), "is_read = 0");
        read_article(&conn, "starred", old(), "is_starred = 1");
        read_article(&conn, "later", old(), "read_later = 1");
        read_article(&conn, "recent", days_ago(29), "is_read = 1");

        let mut expired = expired_articles(&conn, 30).unwrap();
        expired.sort();
        assert_eq!(expired, gone);
        assert_eq!(delete_expired(&conn, &expired, 30).unwrap(), 3);
        assert!(expired_articles(&conn, 30).unwrap().is_empty());
        let indexed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM articles_fts WHERE rowid IN (?1, ?2, ?3)",
                gone,
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexed, 0);
    }

    #[test]
    fn retention_spares_an_article_marked_unread_in_the_meantime() {
        let (conn, _) = test_db();
        let id = read_article(&conn, "old", days_ago(31), "is_read = 1");
        let expired = expired_articles(&conn, 30).unwrap();
        set_read(&conn, id, false).unwrap();
        assert_eq!(delete_expired(&conn, &expired, 30).unwrap(), 0);
    }

    #[test]
    fn retention_compares_instants_on_the_day_of_the_cutoff() {
        let (conn, _) = test_db();
        let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
        let just_before = (cutoff - chrono::Duration::seconds(5)).to_rfc3339();
        let id = read_article(&conn, "old", Some(just_before), "is_read = 1");
        assert_eq!(expired_articles(&conn, 30).unwrap(), [id]);
    }

    #[test]
    fn retention_keeps_everything_without_a_sensible_setting() {
        let (conn, _) = test_db();
        assert_eq!(retention_days(&conn), None);
        for (value, days) in [("forever", None), ("0", None), ("-7", None), ("30", Some(30))] {
            set_setting(&conn, "retention_days", value).unwrap();
            assert_eq!(retention_days(&conn), days, "{value}");
        }
    }
}
