// Global toast notifications.
//
// A single transient pill at the bottom of the window, driven by a tiny
// store so any module — React component or not — can raise one without
// threading a callback through props.
//
// Two flavours:
//   • show   — a brief confirmation ("Marked 12 read")
//   • error  — a failure: styled distinctly, held far longer, dismissible

import { create } from "zustand";
import { errorText } from "./lib/errors";

export type ToastTone = "default" | "error";

export interface ToastItem {
  id: number;
  text: string;
  tone: ToastTone;
  /** ms on screen before auto-dismiss. */
  duration: number;
}

interface ToastState {
  current: ToastItem | null;
  push: (t: Omit<ToastItem, "id">) => number;
  dismiss: (id?: number) => void;
}

// A monotonic counter, not Date.now(): two toasts raised in the same
// millisecond would otherwise collide on the React render key.
let seq = 0;

export const useToasts = create<ToastState>((set, get) => ({
  current: null,
  push: (t) => {
    const id = ++seq;
    set({ current: { ...t, id } });
    return id;
  },
  // `dismiss()` clears whatever is showing; `dismiss(id)` only clears that
  // toast, so a stale timer can't wipe a newer one that has since replaced it.
  dismiss: (id) => {
    const cur = get().current;
    if (cur && (id === undefined || cur.id === id)) set({ current: null });
  },
}));

// A confirmation reads at a glance; an error must survive a glance away.
const SUCCESS_MS = 1900;
const ERROR_MS = 7000;

export const toast = {
  show: (text: string) =>
    useToasts.getState().push({ text, tone: "default", duration: SUCCESS_MS }),
  error: (text: string) =>
    useToasts.getState().push({ text, tone: "error", duration: ERROR_MS }),
};

/** Raise an error toast from any caught exception. */
export function reportError(e: unknown): void {
  toast.error(errorText(e));
}
