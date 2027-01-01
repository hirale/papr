// Read the article list currently shown straight from the React Query cache, so
// the keyboard shortcuts always agree with what the user sees.

import type { QueryClient } from "@tanstack/react-query";
import type { ArticleSummary } from "../types";

export const LIST_KEY = ["articles"];

export function readCurrentItems(qc: QueryClient): ArticleSummary[] {
  const inf = qc.getQueryData(LIST_KEY) as
    | { pages: ArticleSummary[][] }
    | undefined;
  return inf?.pages.flat() ?? [];
}
