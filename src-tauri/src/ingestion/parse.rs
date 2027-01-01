//! Publication dates and source types of the articles a sync brings in.

use crate::models::SourceType;
use url::Url;

/// Clamp a feed-supplied publication date so it never lands in the future.
///
/// Misconfigured or spammy feeds routinely ship entries dated weeks, months,
/// or years ahead. Because the article list sorts on
/// `COALESCE(published_at, fetched_at) DESC`, a single such entry pins itself
/// to the top of the newest-first list permanently, burying genuinely recent
/// articles. A 24-hour grace window absorbs harmless publisher/client clock
/// skew; anything beyond it is clamped down to "now".
pub fn clamp_publish_date(
    date: chrono::DateTime<chrono::Utc>,
) -> chrono::DateTime<chrono::Utc> {
    let now = chrono::Utc::now();
    let cutoff = now + chrono::Duration::hours(24);
    if date > cutoff {
        now
    } else {
        date
    }
}

/// Detect the source type from a feed/site URL — drives differentiated UI.
pub fn detect_source_type(url: &str) -> SourceType {
    let parsed = Url::parse(url).ok();
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .unwrap_or_default();
    if host.contains("youtube.com") || host.contains("youtu.be") {
        SourceType::Youtube
    } else if host.contains("bsky.app") || host.contains("bsky.social") {
        SourceType::Bluesky
    } else if is_reddit_feed(&host, parsed.as_ref().map(|u| u.path()).unwrap_or("")) {
        SourceType::Reddit
    } else {
        SourceType::Rss
    }
}

/// True when `host` + `path` look like a Reddit subreddit RSS feed
/// (`reddit.com` or a subdomain such as `www.`/`old.`, with an `/r/<sub>`
/// path). The Reddit front page feed (`/.rss`, no `/r/`) is intentionally
/// excluded — it is a generic aggregate, not a subreddit source.
fn is_reddit_feed(host: &str, path: &str) -> bool {
    let is_reddit_host = host == "reddit.com" || host.ends_with(".reddit.com");
    is_reddit_host && path.split('/').find(|s| !s.is_empty()) == Some("r")
}

#[cfg(test)]
mod tests {
    use super::{clamp_publish_date, detect_source_type};
    use crate::models::SourceType;
    use chrono::{Duration, Utc};

    #[test]
    fn detects_reddit_subreddit_feed_from_url() {
        for url in [
            "https://www.reddit.com/r/rust/.rss",
            "https://reddit.com/r/rust/.rss",
            "https://old.reddit.com/r/rust/top/.rss",
            "https://www.reddit.com/r/rust/",
        ] {
            assert_eq!(
                detect_source_type(url),
                SourceType::Reddit,
                "expected Reddit for {url}"
            );
        }
    }

    #[test]
    fn reddit_front_page_feed_is_not_classified_as_a_subreddit() {
        // The site-wide aggregate feed (no `/r/<sub>`) is a generic feed.
        assert_eq!(
            detect_source_type("https://www.reddit.com/.rss"),
            SourceType::Rss
        );
    }

    #[test]
    fn non_reddit_url_is_not_classified_as_reddit() {
        // A lookalike host must not be mistaken for Reddit.
        assert_eq!(
            detect_source_type("https://notreddit.com/r/rust/.rss"),
            SourceType::Rss
        );
        assert_eq!(
            detect_source_type("https://example.com/feed.xml"),
            SourceType::Rss
        );
    }

    #[test]
    fn clamp_leaves_past_dates_untouched() {
        let past = Utc::now() - Duration::days(30);
        assert_eq!(clamp_publish_date(past), past);
    }

    #[test]
    fn clamp_allows_small_clock_skew() {
        // A few hours ahead — harmless publisher/client clock skew — is kept.
        let slightly_ahead = Utc::now() + Duration::hours(6);
        assert_eq!(clamp_publish_date(slightly_ahead), slightly_ahead);
    }

    #[test]
    fn clamp_pulls_far_future_dates_back_to_now() {
        let far_future = Utc::now() + Duration::days(365);
        let clamped = clamp_publish_date(far_future);
        assert!(clamped < far_future);
        // Clamped to roughly "now" — within a generous tolerance of the call.
        assert!((Utc::now() - clamped).num_seconds().abs() < 5);
    }

}
