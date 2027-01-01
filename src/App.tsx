import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import * as api from "./api";
import { useUi, READER_FONTS } from "./store";
import { useArticleActions } from "./hooks/articleActions";
import { readCurrentItems } from "./lib/currentList";
import { openInternalBrowser } from "./lib/internalBrowser";
import { useToasts, toast as toastApi, reportError } from "./toast";
import ArticleList from "./components/ArticleList";
import Reader from "./components/Reader";
import SettingsDialog from "./components/SettingsDialog";
import Icon from "./components/Icon";

export default function App() {
  const { t } = useTranslation();
  const qc = useQueryClient();

  const theme = useUi((s) => s.theme);
  const density = useUi((s) => s.density);
  const readerFont = useUi((s) => s.readerFont);
  const readerSize = useUi((s) => s.readerSize);
  const readerLeading = useUi((s) => s.readerLeading);
  const readerWidth = useUi((s) => s.readerWidth);
  const reduceMotion = useUi((s) => s.prefs.reduceMotion);

  const activeToast = useToasts((s) => s.current);
  const dismissToast = useToasts((s) => s.dismiss);
  const [refreshing, setRefreshing] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);

  // ── apply appearance to the document root ──
  useEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = theme;
    root.dataset.density = density;
    const dark = theme === "dark";
    // Keep the native window/webview background on the themed paper colour, so
    // a live window resize never flashes a mismatched colour in the strip the
    // webview has not repainted yet. Mirrors --paper in styles.css.
    getCurrentWindow()
      .setBackgroundColor(dark ? "#121212" : "#F7F7F7")
      .catch(() => {});
  }, [theme, density]);

  // ── dismiss the boot splash once the app shell has mounted ──
  useEffect(() => {
    const el = document.getElementById("app-loading");
    if (!el) return;
    el.classList.add("hide");
    const timer = window.setTimeout(() => el.remove(), 360);
    return () => window.clearTimeout(timer);
  }, []);

  useEffect(() => {
    document.documentElement.dataset.reduceMotion = String(reduceMotion);
  }, [reduceMotion]);

  useEffect(() => {
    const root = document.documentElement.style;
    const font = READER_FONTS[readerFont];
    root.setProperty("--reader-font", font.stack);
    root.setProperty("--reader-font-adjust", font.adjust);
    root.setProperty("--reader-size", `${readerSize}px`);
    root.setProperty("--reader-leading", String(readerLeading / 100));
    root.setProperty("--reader-width", `${readerWidth}px`);
  }, [readerFont, readerSize, readerLeading, readerWidth]);

  // ── toast ──
  // The store owns the queue; App owns only the dwell timer and the render.
  const showToast = toastApi.show;
  useEffect(() => {
    if (!activeToast) return;
    const timer = window.setTimeout(
      () => dismissToast(activeToast.id),
      activeToast.duration,
    );
    return () => window.clearTimeout(timer);
  }, [activeToast, dismissToast]);

  // Article-action failures route to an error toast, not a silent default one.
  const actions = useArticleActions(toastApi.error);

  // ── background refresh events from the Rust scheduler ──
  useEffect(() => {
    const un = listen("feeds-updated", () => {
      qc.invalidateQueries({ queryKey: ["feeds"] });
      qc.invalidateQueries({ queryKey: ["articles"] });
    });
    return () => {
      un.then((f) => f());
    };
  }, [qc]);

  // ── "Settings…" from the menu-bar tray ──
  useEffect(() => {
    const un = listen("tray-open-settings", () => setSettingsOpen(true));
    api
      .takeSettingsRequest()
      .then((requested) => requested && setSettingsOpen(true))
      .catch(() => {});
    return () => {
      un.then((f) => f());
    };
  }, []);

  // A ref — not the `refreshing` state — is the concurrency guard: it must be
  // read-and-set synchronously, and the kick-off has side effects (a network
  // refresh, a toast). A setState updater must stay pure; React invokes it
  // twice under StrictMode, which previously fired the refresh twice in dev.
  // `refreshing` state is kept purely to drive the list-header refresh spinner.
  const refreshingRef = useRef(false);
  const doRefresh = useCallback(() => {
    if (refreshingRef.current) return;
    refreshingRef.current = true;
    setRefreshing(true);
    showToast(t("app.refreshing"));
    api
      .freshrssSync()
      .then((result) => {
        actions.refreshAll();
        showToast(
          result.newArticles > 0
            ? t("app.foundNew", { count: result.newArticles })
            : t("app.upToDate"),
        );
      })
      .catch(reportError)
      .finally(() => {
        refreshingRef.current = false;
        setRefreshing(false);
      });
  }, [actions, showToast, t]);

  const markAllRead = useCallback(async () => {
    try {
      const n = await api.markAllRead();
      actions.refreshAll();
      showToast(n > 0 ? t("app.markedRead", { count: n }) : t("app.nothingToMark"));
    } catch (e) {
      reportError(e);
    }
  }, [actions, showToast, t]);

  // ── global keyboard shortcuts (design app.jsx parity) ──
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement)?.tagName;
      const inField = tag === "INPUT" || tag === "TEXTAREA";
      const mod = e.metaKey || e.ctrlKey;

      // ⌘, and ⌘R work wherever the focus is; only the single-key shortcuts
      // below are held back while a text field has it.
      if (mod && e.key === ",") {
        e.preventDefault();
        setSettingsOpen((open) => !open);
        return;
      }
      if (mod && e.key.toLowerCase() === "r") {
        e.preventDefault();
        doRefresh();
        return;
      }
      if (mod) return;

      // Past this point only the single-key list/reader shortcuts remain —
      // a bare "j" / "s" / "a" etc. Those must never fire while the user is
      // typing into a text field, so bail once the modifier combos above
      // have had their chance.
      if (inField) return;

      // Skip list/reader shortcuts while an overlay owns the keyboard.
      if (document.querySelector(".settings-backdrop, .ctx-menu")) return;

      const st = useUi.getState();

      const items = readCurrentItems(qc);
      const idx = items.findIndex((a) => a.id === st.selectedArticleId);
      const sel = idx >= 0 ? items[idx] : undefined;
      const go = (delta: number) => {
        if (items.length === 0) return;
        const next = items[Math.min(items.length - 1, Math.max(0, idx + delta))];
        if (next) st.openArticle(next.id);
      };

      switch (e.key.toLowerCase()) {
        case "j": e.preventDefault(); go(idx < 0 ? 0 : 1); break;
        case "k": e.preventDefault(); go(-1); break;
        case "o":
          if (sel?.url) {
            e.preventDefault();
            openInternalBrowser(sel.url, sel.title).catch(reportError);
          }
          break;
        case "u":
          if (sel) { e.preventDefault(); actions.setRead(sel.id, !sel.isRead); }
          break;
        case "a":
          if (e.shiftKey) { e.preventDefault(); markAllRead(); }
          break;
        case "d":
          if (e.shiftKey) {
            e.preventDefault();
            st.setTheme(st.theme === "light" ? "dark" : "light");
          }
          break;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // `t` is listed so the shortcut toasts re-bind after a language change.
  }, [qc, actions, doRefresh, markAllRead, showToast, t]);

  return (
    <>
      <div className="app-shell">
        <div className="window">
          <ArticleList
            onToast={showToast}
            onRefresh={doRefresh}
            refreshing={refreshing}
            onOpenSettings={() => setSettingsOpen(true)}
          />
          <Reader onToast={showToast} browserObscured={settingsOpen} />
        </div>
      </div>

      {settingsOpen && (
        <SettingsDialog
          onClose={() => setSettingsOpen(false)}
          onToast={showToast}
        />
      )}

      {/* A live region so screen readers announce each toast; the toast
          itself is position: fixed, so the wrapper adds no layout. */}
      <div role="status" aria-live="polite">
        {activeToast && (
          <div
            className={`toast${activeToast.tone === "error" ? " toast-error" : ""}`}
            key={activeToast.id}
          >
            {activeToast.tone === "error" && (
              <span className="toast-ico" aria-hidden="true">
                <Icon name="alert" size={14} />
              </span>
            )}
            <span className="toast-text">{activeToast.text}</span>
            {activeToast.tone === "error" && (
              <button
                className="toast-dismiss"
                aria-label={t("common.close")}
                onClick={() => dismissToast(activeToast.id)}
              >
                <Icon name="x" size={13} />
              </button>
            )}
          </div>
        )}
      </div>
    </>
  );
}
