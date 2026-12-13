import { describe, expect, it } from "vitest";
import {
  compileSearchQuery,
  getPreparedSearchDoc,
  matchesCompiledLibraryQuery,
  matchesStructuredLibraryQuery,
  tokenizeSearchQuery,
} from "./searchQuery";
import type { LibraryComic } from "./types";

const baseComic: LibraryComic = {
  id: "cp:meigongfan",
  sourceUri: "cp:meigongfan",
  name: "迷宫饭",
  location: "迷宫饭",
  author: "九井谅子",
  tags: ["奇幻", "美食", "日常 四格"],
  localPath: "E:\\书架\\迷宫饭",
  chapterCount: 97,
  imageCount: 2400,
  readProgressPage: 0,
  scanStatus: "matched",
  favorited: true,
  seriesStatus: "completed",
  bookmarkCount: 2,
  readingDirection: "rtl",
  fitMode: "contain",
};

describe("searchQuery", () => {
  it("tokenizes prefixed and quoted search terms", () => {
    expect(
      tokenizeSearchQuery('author:九井 tag:"日常 四格" is:bookmarked 迷宫'),
    ).toEqual([
      { prefix: "author", value: "九井" },
      { prefix: "tag", value: "日常 四格" },
      { prefix: "is", value: "bookmarked" },
      { prefix: undefined, value: "迷宫" },
    ]);
  });

  it("matches structured prefixes and multi-token intersections", () => {
    expect(
      matchesStructuredLibraryQuery(
        baseComic,
        'author:九井 tag:"日常 四格" source:cp is:unread is:completed is:bookmarked',
      ),
    ).toBe(true);
    expect(matchesStructuredLibraryQuery(baseComic, "source:mhg")).toBe(false);
    expect(matchesStructuredLibraryQuery(baseComic, "author:藤本树")).toBe(
      false,
    );
    expect(
      matchesStructuredLibraryQuery(
        { ...baseComic, bookmarkCount: 0 },
        "is:bookmarked",
      ),
    ).toBe(false);
    expect(matchesStructuredLibraryQuery(baseComic, "九井 美食")).toBe(true);
  });

  it("caches PreparedSearchDoc per comic via WeakMap and filters 5,000 comics with single-pass query compilation", () => {
    const doc1 = getPreparedSearchDoc(baseComic);
    const doc2 = getPreparedSearchDoc(baseComic);
    expect(doc1).toBe(doc2);

    const catalog: LibraryComic[] = Array.from({ length: 5000 }, (_, i) => ({
      ...baseComic,
      id: i % 2 === 0 ? `cp:comic-${i}` : `mhg:comic-${i}`,
      sourceUri: i % 2 === 0 ? `cp:comic-${i}` : `mhg:comic-${i}`,
      name: i === 4242 ? "葬送的芙莉莲" : `测试漫画 #${i}`,
      location: i === 4242 ? "葬送的芙莉莲" : `测试漫画 #${i}`,
      author: i % 50 === 0 ? "山田钟人" : `作者${i % 100}`,
      tags: i % 25 === 0 ? ["奇幻", "治愈"] : ["日常"],
      favorited: i % 10 === 0,
    }));

    // Warm WeakMap cache once (simulates initial library mount)
    for (const comic of catalog) {
      getPreparedSearchDoc(comic);
    }

    const compiled = compileSearchQuery("author:山田 source:cp tag:治愈 is:favorited");
    const matched = catalog.filter((comic) =>
      matchesCompiledLibraryQuery(comic, compiled),
    );
    // Multiples of 50 are also multiples of 25, 10, and 2 -> 5000 / 50 = 100 hits
    expect(matched).toHaveLength(100);

    const titleCompiled = compileSearchQuery("芙莉莲");
    const titleMatched = catalog.filter((comic) =>
      matchesCompiledLibraryQuery(comic, titleCompiled),
    );
    expect(titleMatched).toHaveLength(1);
    expect(titleMatched[0].id).toBe("cp:comic-4242");
  });
});
