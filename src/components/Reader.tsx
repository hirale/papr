import { useQuery } from "@tanstack/react-query";
import { LogicalPosition, LogicalSize } from "@tauri-apps/api/dpi";
import { Webview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import * as api from "../api";
import { useUi } from "../store";
import { useArticleActions } from "../hooks/articleActions";
import { fullDate } from "../lib/feedMeta";
import { isMac } from "../lib/platform";
import { openInternalBrowser } from "../lib/internalBrowser";
import { reportError, toast } from "../toast";
import type { ArticleDetail } from "../types";
import Icon from "./Icon";
import ContextMenu, { type MenuEntry } from "./ContextMenu";

interface Props {
  onToast: (msg: string) => void;
  browserObscured?: boolean;
}

const READER_BROWSER_LABEL = "papr-reader-browser";
const BROWSER_PROFILE = "browser-profile";

function youtubeId(url: string | null): string | null {
  if (!url) return null;
  const m =
    url.match(/[?&]v=([\w-]{11})/) || url.match(/youtu\.be\/([\w-]{11})/);
  return m ? m[1] : null;
}

/** Plain, entity-decoded text of an HTML body — for the reading-time estimate.
 *  A bare `replace(/<[^>]+>/g, " ")` tag-strip leaves HTML entities intact, so
 *  `Tom &amp; Jerry &mdash; done` would be counted as 5 words / 28 chars when
 *  the real text ("Tom & Jerry — done") is 4 words / 18 chars — inflating the
 *  estimate on entity-heavy articles. Parsing into an inert document decodes
 *  every entity (`&amp;` → `&`, `&mdash;` → `—`) and drops markup cleanly. */
function bodyPlainText(html: string): string {
  if (!html) return "";
  // DOMParser documents are inert — nothing here executes or loads.
  return new DOMParser().parseFromString(html, "text/html").body.textContent ?? "";
}

/** CJK ideographs + Japanese kana + Korean Hangul — scripts read by the
 *  character, not the whitespace-delimited word. */
const CJK_CHAR = /[぀-ヿ㐀-鿿가-힯豈-﫿]/u;
/** Global-flagged variant of `CJK_CHAR` for stripping every CJK glyph. */
const CJK_CHAR_GLOBAL = new RegExp(CJK_CHAR.source, "gu");

/** Estimate reading time in minutes for an article body's plain text.
 *
 *  A mixed-script estimate: CJK scripts have no word spacing, so they are
 *  counted by the character (~480 chars/min); latin-script text is counted by
 *  the whitespace-delimited word (~220 wpm). The two contributions are *summed*
 *  — the previous `Math.max(words/220, chars/480)` always lost for English
 *  (a 1000-word article spans ~5500 chars, so `chars/480` ≈ 11 dwarfed the
 *  true `words/220` ≈ 4.5), inflating every latin-script article ~2-3×. */
function estimateReadMinutes(text: string): number {
  let cjkChars = 0;
  for (const ch of text) {
    if (CJK_CHAR.test(ch)) cjkChars++;
  }
  // Words, with CJK characters stripped so they are not also counted as
  // single-character "words" by the latin path.
  const latinWords = text
    .replace(CJK_CHAR_GLOBAL, " ")
    .trim()
    .split(/\s+/)
    .filter(Boolean).length;
  const minutes = cjkChars / 480 + latinWords / 220;
  return Math.max(2, Math.round(minutes));
}

/** Decode a URL fragment, tolerating a malformed `%` escape. A real-world
 *  anchor can carry a literal percent (`#100%-growth`, `#section-50%`), which
 *  is not a valid escape sequence — `decodeURIComponent` throws `URIError` on
 *  it. The bare value still works as an `id` lookup, so fall back to it rather
 *  than letting the throw escape the click handler and kill the link. */
function decodeFragment(frag: string): string {
  try {
    return decodeURIComponent(frag);
  } catch {
    return frag;
  }
}

/** Pull the in-page fragment out of a link click, or null if it isn't one.
 *
 *  Two shapes count as in-page: a bare `#frag` href, and — because the body
 *  HTML is sanitized with the article's URL as the rewrite base — an absolute
 *  `https://site/article#frag` that resolves to the very article being read.
 *  `sourceUrl` is the article's own URL, used to recognise that second case.
 */
function inPageFragment(raw: string, sourceUrl: string | null): string | null {
  if (raw[0] === "#") return decodeFragment(raw.slice(1));
  if (!sourceUrl) return null;
  try {
    const u = new URL(raw);
    const b = new URL(sourceUrl);
    if (u.hash && u.origin === b.origin && u.pathname === b.pathname) {
      return decodeFragment(u.hash.slice(1));
    }
  } catch {
    /* not a parseable absolute URL — treat as external */
  }
  return null;
}

/** Build a click handler for links inside injected HTML (the article
 *  body). In-page anchor links (footnotes, tables of contents) scroll to
 *  their target within the reader; everything else opens in the built-in
 *  browser — a bare <a> click would otherwise navigate the Tauri webview away
 *  from the app entirely (or, for a fragment link, to a bogus `app://…#frag`). */
function waitForWebview(view: Webview): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    let settled = false;
    const finish = (fn: () => void) => {
      if (settled) return;
      settled = true;
      fn();
    };
    view.once("tauri://created", () => finish(resolve)).catch(reject);
    view
      .once("tauri://error", (event) =>
        finish(() => reject(new Error(String(event.payload)))),
      )
      .catch(reject);
  });
}

function canEmbedUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

function makeLinkClickHandler(
  sourceUrl: string | null,
  openUrl: (url: string) => void = (url) =>
    openInternalBrowser(url).catch(reportError),
) {
  return (e: React.MouseEvent) => {
    const link = (e.target as HTMLElement).closest("a");
    if (!link) return;
    const raw = link.getAttribute("href");
    if (!raw) return;
    e.preventDefault();

    const hash = inPageFragment(raw, sourceUrl);
    if (hash != null) {
      if (hash === "") return; // bare `#` — no element to reach
      const root = link.closest(".article-body");
      // getElementById can't be scoped to the body, so match by id or the
      // legacy `<a name>` form within the rendered content.
      const target = root?.querySelector(
        `[id="${CSS.escape(hash)}"], a[name="${CSS.escape(hash)}"]`,
      );
      target?.scrollIntoView({ behavior: "smooth", block: "start" });
      return;
    }

    openUrl(link.href);
  };
}

export default function Reader({ onToast, browserObscured = false }: Props) {
  const { t } = useTranslation();
  const actions = useArticleActions(toast.error);
  const id = useUi((s) => s.selectedArticleId);
  const showReadingTime = useUi((s) => s.prefs.showReadingTime);

  const [scrolled, setScrolled] = useState(false);
  const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number } | null>(null);
  const [heroBroken, setHeroBroken] = useState(false);
  const [progress, setProgress] = useState(0);
  const [browserUrl, setBrowserUrl] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const browserHostRef = useRef<HTMLDivElement>(null);
  const browserViewRef = useRef<Webview | null>(null);
  const browserObscuredRef = useRef(browserObscured);

  const article = useQuery({
    queryKey: ["article", id],
    queryFn: () => api.getArticle(id as number),
    enabled: id != null,
  });
  const a: ArticleDetail | undefined = article.data;

  const readMinutes = useMemo(() => {
    return estimateReadMinutes(bodyPlainText(a?.contentHtml || ""));
  }, [a?.contentHtml]);

  // Reset reader view on article change.
  useEffect(() => {
    setBrowserUrl(null);
    setScrolled(false);
    setHeroBroken(false);
    setProgress(0);
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  }, [id]);

  const openBrowserPane = useCallback((url: string) => {
    if (!canEmbedUrl(url)) {
      openInternalBrowser(url).catch(reportError);
      return;
    }
    setScrolled(false);
    setProgress(0);
    setBrowserUrl(url);
  }, []);

  const closeBrowserPane = useCallback(() => {
    setBrowserUrl(null);
  }, []);

  useEffect(() => {
    browserObscuredRef.current = browserObscured;
    const view = browserViewRef.current;
    if (!view) return;
    (browserObscured ? view.hide() : view.show()).catch(reportError);
  }, [browserObscured]);

  useEffect(() => {
    if (!browserUrl) {
      const current = browserViewRef.current;
      browserViewRef.current = null;
      current?.close().catch(() => {});
      return;
    }

    let cancelled = false;
    let cleanupLayout = () => {};

    const setBounds = async (view: Webview, host: HTMLDivElement) => {
      const rect = host.getBoundingClientRect();
      await view.setPosition(
        new LogicalPosition(Math.max(0, Math.round(rect.left)), Math.max(0, Math.round(rect.top))),
      );
      await view.setSize(
        new LogicalSize(Math.max(320, Math.round(rect.width)), Math.max(240, Math.round(rect.height))),
      );
    };

    const mount = async () => {
      const host = browserHostRef.current;
      if (!host) return;

      const existing = await Webview.getByLabel(READER_BROWSER_LABEL);
      await existing?.close().catch(() => {});
      if (cancelled) return;

      const rect = host.getBoundingClientRect();
      const view = new Webview(getCurrentWindow(), READER_BROWSER_LABEL, {
        url: browserUrl,
        x: Math.max(0, Math.round(rect.left)),
        y: Math.max(0, Math.round(rect.top)),
        width: Math.max(320, Math.round(rect.width)),
        height: Math.max(240, Math.round(rect.height)),
        focus: true,
        dataDirectory: BROWSER_PROFILE,
      });
      browserViewRef.current = view;
      await waitForWebview(view);
      if (cancelled) {
        await view.close().catch(() => {});
        return;
      }
      if (browserObscuredRef.current) {
        await view.hide().catch(reportError);
      } else {
        await view.setFocus().catch(() => {});
      }

      const resize = () => setBounds(view, host).catch(() => {});
      const observer = new ResizeObserver(resize);
      observer.observe(host);
      window.addEventListener("resize", resize);
      cleanupLayout = () => {
        observer.disconnect();
        window.removeEventListener("resize", resize);
      };
      resize();
    };

    mount().catch(reportError);

    return () => {
      cancelled = true;
      cleanupLayout();
      const current = browserViewRef.current;
      if (current?.label === READER_BROWSER_LABEL) {
        browserViewRef.current = null;
        current.close().catch(() => {});
      }
    };
  }, [browserUrl]);

  // Hide article-body images that fail to load — a broken-image icon in the
  // middle of an article is just noise. Runs whenever the body changes.
  useEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    const hide = (e: Event) => {
      (e.currentTarget as HTMLElement).style.display = "none";
    };
    const watched: HTMLImageElement[] = [];
    el.querySelectorAll("img").forEach((img) => {
      if (img.complete && img.naturalWidth === 0) {
        img.style.display = "none";
      } else {
        img.addEventListener("error", hide);
        watched.push(img);
      }
    });
    return () => watched.forEach((img) => img.removeEventListener("error", hide));
  }, [a?.id, a?.contentHtml]);

  const onScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    setScrolled(el.scrollTop > 8);
    const max = el.scrollHeight - el.clientHeight;
    setProgress(max > 0 ? Math.min(1, el.scrollTop / max) : 0);
  };


  const copyLink = () => {
    if (!a?.url) return;
    navigator.clipboard.writeText(a.url).then(() => onToast(t("reader.linkCopied")), () => {});
  };
  if (id == null) {
    const kbd = {
      fontFamily: "var(--mono)",
      fontSize: 10,
      padding: "1px 5px",
      border: "1px solid var(--hair)",
      borderRadius: 3,
    };
    return (
      <div className="reader" role="main">
        {isMac && <div className="reader-toolbar" data-tauri-drag-region />}
        <div className="empty" style={{ flex: 1 }}>
          <div className="glyph">
            <Icon name="rss" size={22} />
          </div>
          <div>{t("reader.emptySelectArticle")}</div>
          <div style={{ fontSize: 11.5, color: "var(--muted-2)" }}>
            {t("reader.emptyHintPrefix")} <kbd style={kbd}>J</kbd> /{" "}
            <kbd style={kbd}>K</kbd> {t("reader.emptyHintSuffix")}
          </div>
        </div>
      </div>
    );
  }

  // An article is selected but its detail isn't loaded yet — still fetching
  // or the fetch failed. Surface that explicitly instead of falling through
  // to the "select an article" empty state, which would be misleading.
  if (!a) {
    return (
      <div className="reader" role="main">
        {isMac && <div className="reader-toolbar" data-tauri-drag-region />}
        {article.isError ? (
          <div className="empty" style={{ flex: 1 }}>
            <div className="glyph">
              <Icon name="alert" size={22} />
            </div>
            <div>{t("reader.loadError")}</div>
            <button
              className="empty-retry"
              onClick={() => article.refetch()}
              disabled={article.isFetching}
            >
              <Icon name="refresh" size={12} />
              {t("common.retry")}
            </button>
          </div>
        ) : (
          <div className="reader-scroll">
            <div className="article reader-content" aria-hidden="true">
              <div className="sk-line" style={{ width: "28%" }} />
              <div
                className="sk-line"
                style={{ width: "82%", height: 24, marginBottom: 18 }}
              />
              <div
                className="sk-line"
                style={{ width: "44%", marginBottom: 30 }}
              />
              {Array.from({ length: 9 }).map((_, i) => (
                <div
                  key={i}
                  className="sk-line"
                  style={{ width: i % 3 === 2 ? "58%" : "100%", height: 12 }}
                />
              ))}
            </div>
          </div>
        )}
      </div>
    );
  }

  const body = a.contentHtml || "";

  const ytId = a.sourceType === "youtube" ? youtubeId(a.url) : null;

  return (
    <div className="reader" role="main">
      <div
        className={`reader-toolbar ${scrolled ? "scrolled" : ""}`}
        {...(isMac && { "data-tauri-drag-region": true })}
      >
        <button
          className="tb-btn"
          onClick={() => actions.setRead(a.id, !a.isRead)}
          title={
            a.isRead
              ? t("articleList.menuMarkUnread")
              : t("articleList.menuMarkRead")
          }
          aria-label={
            a.isRead
              ? t("articleList.menuMarkUnread")
              : t("articleList.menuMarkRead")
          }
        >
          <Icon name={a.isRead ? "circle" : "check"} size={16} />
        </button>
        <button
          className="tb-btn"
          title={t("reader.tbOpenInBrowser")}
          aria-label={t("reader.tbOpenInBrowser")}
          onClick={() => a.url && openBrowserPane(a.url)}
          disabled={!a.url}
        >
          <Icon name="open" size={16} />
        </button>
        <div className="tb-btn spacer" />
      </div>

      <div className="read-progress-track" aria-hidden="true">
        <div
          className="read-progress"
          style={{ transform: `scaleX(${progress})` }}
        />
      </div>

      {browserUrl ? (
        <div className="reader-browser">
          <div className="reader-browser-bar">
            <button
              className="reader-browser-back"
              onClick={closeBrowserPane}
              title={t("reader.backToArticle")}
              aria-label={t("reader.backToArticle")}
            >
              <Icon name="chevron-right" size={14} className="back-icon" />
              <span>{t("reader.backToArticle")}</span>
            </button>
            <span className="reader-browser-url" title={browserUrl}>
              {browserUrl}
            </span>
          </div>
          <div className="reader-browser-host" ref={browserHostRef} />
        </div>
      ) : (
        <div
          className="reader-scroll"
          ref={scrollRef}
          onScroll={onScroll}
          onContextMenu={(e) => {
            e.preventDefault();
            setCtxMenu({ x: e.clientX, y: e.clientY });
          }}
        >
          <article className="article reader-content" key={a.id}>
          <span className="article-feed">
            <Icon name="rss" size={13} />
            {a.feedTitle}
          </span>
          <h1 className="article-title">{a.title}</h1>
          <div className="article-meta">
            {a.author && <span className="author">{a.author}</span>}
            {a.author && a.publishedAt && <span>·</span>}
            {a.publishedAt && <span>{fullDate(a.publishedAt)}</span>}
            {showReadingTime && (
              <>
                <span>·</span>
                <span>{t("reader.readMinutes", { count: readMinutes })}</span>
              </>
            )}
          </div>

          {ytId ? (
            <iframe
              style={{ width: "100%", aspectRatio: "16 / 9" }}
              // Privacy-enhanced host: YouTube sets no tracking cookies
              // until the viewer actually starts the video.
              src={`https://www.youtube-nocookie.com/embed/${ytId}`}
              title={a.title}
              referrerPolicy="strict-origin-when-cross-origin"
              allowFullScreen
            />
          ) : (
            a.imageUrl &&
            !heroBroken &&
            // Skip the hero when the body already embeds the same image, so
            // feeds that repeat their lead image don't show it twice.
            !body.includes(a.imageUrl) && (
              <img
                className="article-hero"
                src={a.imageUrl}
                alt=""
                onError={() => setHeroBroken(true)}
              />
            )
          )}

          {a.enclosures
            .filter((e) => e.mimeType?.startsWith("video"))
            .map((e, i) => (
              <div className="enclosure" key={`v${i}`}>
                <video controls src={e.url} />
              </div>
            ))}

          <div
            className="article-body"
            ref={bodyRef}
            onClick={makeLinkClickHandler(a.url, openBrowserPane)}
            dangerouslySetInnerHTML={{
              __html: body || `<p><em>${t("reader.noContent")}</em></p>`,
            }}
          />
          </article>
        </div>
      )}

      {ctxMenu && (
        <ContextMenu
          x={ctxMenu.x}
          y={ctxMenu.y}
          items={[
            ...(a.url
              ? [
                  {
                    icon: "open",
                    label: t("reader.tbOpenInBrowser"),
                    onClick: () => openBrowserPane(a.url!),
                  },
                ]
              : []),
            { separator: true },
            ...(a.url
              ? [{ icon: "copy", label: t("reader.tbCopyLink"), onClick: copyLink }]
              : []),
          ] as MenuEntry[]}
          onClose={() => setCtxMenu(null)}
        />
      )}
    </div>
  );
}
