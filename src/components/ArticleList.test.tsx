// @vitest-environment happy-dom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { ArticleSummary } from "../types";

const { rows, articles } = vi.hoisted(() => ({
  rows: { first: 0, count: 2 },
  articles: [] as ArticleSummary[],
}));

// happy-dom has no layout, so the real virtualizer would draw nothing. Like
// the real one, this keys rows by index and unmounts the ones out of view.
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: () => ({
    range: null,
    getVirtualItems: () =>
      Array.from({ length: rows.count }, (_, i) => ({
        index: rows.first + i,
        key: rows.first + i,
        start: 0,
      })),
    getTotalSize: () => 0,
    measureElement: () => {},
    scrollToIndex: () => {},
    scrollToOffset: () => {},
  }),
}));

vi.mock("../api", () => ({
  listFeeds: async () => [],
  listArticles: async () => articles,
  setSetting: async () => {},
  refreshTray: async () => {},
}));

import ArticleList from "./ArticleList";

const article = (id: number, imageUrl: string | null) =>
  ({
    id,
    feedId: 1,
    feedTitle: "Feed",
    title: `Article ${id}`,
    snippet: "Snippet",
    url: null,
    imageUrl,
    isRead: false,
    publishedAt: null,
  }) as ArticleSummary;

let root: Root;
let host: HTMLElement;
const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });

const draw = async () => {
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <ArticleList
          onToast={() => {}}
          onRefresh={() => {}}
          refreshing={false}
          onOpenSettings={() => {}}
        />
      </QueryClientProvider>,
    );
  });
  // The queries start once the first render is committed, at the end of `act`.
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
};

const scrollTo = async (first: number, count: number) => {
  Object.assign(rows, { first, count });
  await draw();
};

const row = (id: number) => host.querySelector(`#option-article-${id}`)!;

const failImage = (id: number) =>
  act(async () => {
    row(id).querySelector("img")!.dispatchEvent(new Event("error"));
  });

beforeEach(async () => {
  (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
  articles.splice(
    0,
    articles.length,
    article(1, "https://example.com/broken.jpg"),
    article(2, "https://example.com/fine.jpg"),
    article(3, null),
  );
  client.clear();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await scrollTo(0, 3);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

test("a row whose picture fails to load takes the layout without a picture", async () => {
  expect(row(1).className).toContain("has-thumb");
  expect(row(3).className).toContain("no-thumb");

  await failImage(1);

  expect(row(1).className).toContain("no-thumb");
  expect(row(1).className).not.toContain("has-thumb");
  expect(row(1).querySelector(".art-thumb")).toBeNull();
  expect(row(2).className).toContain("has-thumb");
});

test("the row keeps that layout after it was scrolled away and drawn again", async () => {
  await failImage(1);
  await scrollTo(1, 2);
  expect(row(1)).toBeNull();

  await scrollTo(0, 3);

  expect(row(1).className).toContain("no-thumb");
  expect(row(1).querySelector("img")).toBeNull();
});
