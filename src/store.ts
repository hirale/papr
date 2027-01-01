// Global UI state. Server data (feeds, articles…) lives in React Query;
// this store holds the open article plus the appearance preferences the
// settings drive.

import { create } from "zustand";
import * as api from "./api";

export type Theme = "light" | "dark";
export type Density = "compact" | "cozy" | "spacious";
export type ViewMode = "list" | "card";
export type ReaderFont = "serif" | "sans" | "hyperlegible";

/** Reader title/body typeface options. `stack` feeds the `--reader-font` CSS
 *  variable; `adjust` nudges the body font-size — sans and Hyperlegible read
 *  visually larger than the serif at the same pixel size, so they shrink a
 *  touch to keep the optical size even across choices. */
export const READER_FONTS: Record<ReaderFont, { stack: string; adjust: string }> = {
  serif: { stack: "var(--serif)", adjust: "0px" },
  sans: { stack: "var(--ui)", adjust: "-1.5px" },
  hyperlegible: { stack: "'Atkinson Hyperlegible', var(--ui)", adjust: "-1.5px" },
};

/** Valid ranges for the reader appearance sliders — the single source of
 *  truth shared by the Settings sliders, persistence validation, and the
 *  `setReader` write guard, so all three stay in lockstep. */
export const READER_BOUNDS = {
  size: { min: 14, max: 22 },
  leading: { min: 130, max: 200 },
  width: { min: 520, max: 840 },
} as const;

/** Clamp `n` into `[min, max]`. */
function clamp(n: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, n));
}

/** Behavioural preferences driven by the Settings panel. */
export interface Prefs {
  showCardThumbs: boolean;
  reduceMotion: boolean;
  showReadingTime: boolean;
}

const ls = {
  get: (k: string, fallback: string) => localStorage.getItem(k) ?? fallback,
  /** A persisted enum value, validated against `allowed` — a corrupt or
   *  stale value falls back instead of flowing through an unchecked cast. */
  oneOf: <T extends string>(k: string, allowed: readonly T[], fallback: T): T => {
    const v = localStorage.getItem(k);
    return v != null && (allowed as readonly string[]).includes(v)
      ? (v as T)
      : fallback;
  },
  /** A persisted number, clamped to `[min, max]`. localStorage is
   *  webview-writable and may hold a corrupt non-numeric value (NaN would
   *  reach a CSS variable like `--reader-size: NaNpx` and break the layout)
   *  or a stale out-of-range value from an older build with different
   *  slider limits — both would distort the reader. NaN falls back; an
   *  in-band-but-out-of-range value is clamped into range. */
  num: (k: string, fallback: number, min: number, max: number) => {
    const v = localStorage.getItem(k);
    if (v == null) return fallback;
    const n = Number(v);
    if (!Number.isFinite(n)) return fallback;
    return clamp(n, min, max);
  },
  bool: (k: string, fallback: boolean) => {
    const v = localStorage.getItem(k);
    return v == null ? fallback : v === "1";
  },
  set: (k: string, v: string | number | boolean) =>
    localStorage.setItem(k, typeof v === "boolean" ? (v ? "1" : "0") : String(v)),
};

interface UiState {
  /** Currently open article, or null. */
  selectedArticleId: number | null;

  // appearance preferences
  theme: Theme;
  density: Density;
  viewMode: ViewMode;
  readerFont: ReaderFont;
  readerSize: number;
  readerLeading: number;
  readerWidth: number;

  // behavioural preferences
  prefs: Prefs;

  openArticle: (id: number | null) => void;

  setTheme: (t: Theme) => void;
  setDensity: (d: Density) => void;
  setReaderFont: (v: ReaderFont) => void;
  setReader: (p: Partial<Pick<UiState, "readerSize" | "readerLeading" | "readerWidth">>) => void;

  setPref: (patch: Partial<Prefs>) => void;
}

const PREF_KEYS: (keyof Prefs)[] = [
  "showCardThumbs",
  "reduceMotion",
  "showReadingTime",
];

/** Mirror the active theme into the backend settings table so the Rust side
 *  can paint the native window in the matching colour *before* the webview
 *  loads on the next launch — without this, a dark-theme user sees a brief
 *  light flash at window-create time (the `tauri.conf.json` background is a
 *  fixed light colour the backend has no other way to override). Mirrors the
 *  way `i18n.ts` persists the language for backend-localised text. */
function mirrorTheme(theme: Theme): void {
  api.setSetting("theme", theme).catch(() => {});
}

/** Resolve the persisted reader font, migrating the pre-0.2 boolean
 *  `useSerif` toggle (serif on/off) to the named-typeface preference. */
function loadReaderFont(): ReaderFont {
  const v = localStorage.getItem("readerFont");
  if (v === "serif" || v === "sans" || v === "hyperlegible") return v;
  return localStorage.getItem("useSerif") === "0" ? "sans" : "serif";
}

function loadPrefs(): Prefs {
  return {
    showCardThumbs: ls.bool("pref.showCardThumbs", true),
    reduceMotion: ls.bool("pref.reduceMotion", false),
    showReadingTime: ls.bool("pref.showReadingTime", true),
  };
}

export const useUi = create<UiState>((set) => ({
  selectedArticleId: null,

  theme: ls.oneOf<Theme>("theme", ["light", "dark"], "light"),
  density: ls.oneOf<Density>(
    "density",
    ["compact", "cozy", "spacious"],
    "cozy",
  ),
  viewMode: ls.oneOf<ViewMode>("viewMode", ["list", "card"], "list"),
  readerFont: loadReaderFont(),
  readerSize: ls.num("readerSize", 17, READER_BOUNDS.size.min, READER_BOUNDS.size.max),
  readerLeading: ls.num(
    "readerLeading",
    165,
    READER_BOUNDS.leading.min,
    READER_BOUNDS.leading.max,
  ),
  readerWidth: ls.num("readerWidth", 680, READER_BOUNDS.width.min, READER_BOUNDS.width.max),

  prefs: loadPrefs(),

  openArticle: (id) => set({ selectedArticleId: id }),

  setTheme: (theme) => { ls.set("theme", theme); mirrorTheme(theme); set({ theme }); },
  setDensity: (density) => { ls.set("density", density); set({ density }); },
  setReaderFont: (readerFont) => { ls.set("readerFont", readerFont); set({ readerFont }); },
  setReader: (p) => {
    // Clamp on write too: any caller (or a stale slider range) is kept from
    // pushing an out-of-range value into the persisted store or a CSS var.
    const next: Partial<Pick<UiState, "readerSize" | "readerLeading" | "readerWidth">> = {};
    if (p.readerSize != null) {
      next.readerSize = clamp(p.readerSize, READER_BOUNDS.size.min, READER_BOUNDS.size.max);
      ls.set("readerSize", next.readerSize);
    }
    if (p.readerLeading != null) {
      next.readerLeading = clamp(
        p.readerLeading,
        READER_BOUNDS.leading.min,
        READER_BOUNDS.leading.max,
      );
      ls.set("readerLeading", next.readerLeading);
    }
    if (p.readerWidth != null) {
      next.readerWidth = clamp(p.readerWidth, READER_BOUNDS.width.min, READER_BOUNDS.width.max);
      ls.set("readerWidth", next.readerWidth);
    }
    set(next);
  },

  setPref: (patch) => {
    for (const k of PREF_KEYS) {
      if (patch[k] !== undefined) ls.set(`pref.${k}`, patch[k] as string | boolean);
    }
    set((s) => ({ prefs: { ...s.prefs, ...patch } }));
  },
}));

// Seed the backend's theme copy on startup so an existing install — whose
// theme has lived only in localStorage until now — still gets the native
// launch background themed correctly from the next launch onward.
mirrorTheme(useUi.getState().theme);
