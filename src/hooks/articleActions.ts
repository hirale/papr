// Shared article mutations. The list, the reading pane and the keyboard
// shortcuts go through this so cache patching stays consistent everywhere.

import { useQueryClient } from "@tanstack/react-query";
import * as api from "../api";
import { errorText } from "../lib/errors";
import type { ArticleSummary } from "../types";

/**
 * `onError` (when supplied) is called with a localized message if a mutation
 * fails: callers fire these actions without awaiting, so without it a failure
 * would be a silent unhandled rejection.
 */
export function useArticleActions(onError?: (msg: string) => void) {
  const qc = useQueryClient();

  const patch = (id: number, p: Pick<ArticleSummary, "isRead">) => {
    qc.setQueriesData({ queryKey: ["articles"] }, (old: any) => {
      if (!old?.pages) return old;
      return {
        ...old,
        pages: old.pages.map((page: ArticleSummary[]) =>
          page.map((x) => (x.id === id ? { ...x, ...p } : x)),
        ),
      };
    });
    qc.setQueryData(["article", id], (old: any) =>
      old ? { ...old, ...p } : old,
    );
  };

  /** Refetch every article after a sync or a bulk change. */
  const refreshAll = () => {
    for (const key of ["feeds", "articles", "article"]) {
      qc.invalidateQueries({ queryKey: [key] });
    }
  };

  return {
    refreshAll,
    async setRead(id: number, read: boolean) {
      try {
        await api.markRead(id, read);
        patch(id, { isRead: read });
        qc.invalidateQueries({ queryKey: ["feeds"] });
        // `refetchType: "none"` avoids yanking the row out of the list the
        // user is looking at.
        qc.invalidateQueries({ queryKey: ["articles"], refetchType: "none" });
      } catch (e) {
        onError?.(errorText(e));
      }
    },
  };
}
