// Thin typed wrappers over the Tauri command surface (src-tauri/src/commands.rs).

import { invoke } from "@tauri-apps/api/core";
import type { ArticleDetail, ArticleSummary, Feed } from "./types";

// ── feeds ──
export const listFeeds = () => invoke<Feed[]>("list_feeds");

// ── articles ──
/** One page of the unread queue, oldest article first. */
export const listUnread = (limit: number, offset: number) =>
  invoke<ArticleSummary[]>("list_unread", { limit, offset });

export const getArticle = (id: number) =>
  invoke<ArticleDetail>("get_article", { id });
export const markRead = (id: number, read: boolean) =>
  invoke<void>("mark_read", { id, read });
export const markAllRead = () => invoke<number>("mark_all_read");

// ── settings ──
export const getSetting = (key: string) =>
  invoke<string | null>("get_setting", { key });
export const setSetting = (key: string, value: string) =>
  invoke<void>("set_setting", { key, value });

// ── FreshRSS sync ──
export interface FreshRssStatus {
  connected: boolean;
  url: string | null;
}
export interface FreshRssSyncResult {
  reconciledArticles: number;
  newArticles: number;
  remoteUnreadArticles: number;
  matchedUnreadArticles: number;
  skippedUnreadArticles: number;
  skippedUnreadNoStream: number;
  skippedUnreadNoFeed: number;
  skippedUnreadNoIdentity: number;
}
export const freshrssStatus = () => invoke<FreshRssStatus>("freshrss_status");
export const freshrssConnect = (
  url: string,
  username: string,
  password: string,
) => invoke<void>("freshrss_connect", { url, username, password });
export const freshrssDisconnect = () => invoke<void>("freshrss_disconnect");
export const freshrssSync = () => invoke<FreshRssSyncResult>("freshrss_sync");

// ── tray ──
export const refreshTray = () => invoke<void>("refresh_tray");
/** Whether "Settings…" in the tray is what opened this window. */
export const takeSettingsRequest = () =>
  invoke<boolean>("take_settings_request");
