import { describe, expect, it } from "vitest";
import {
  applyLibraryDelta,
  isSameComicSnapshot,
  mergeComicsPreservingRefs,
} from "./comicMerge";
import { getPreparedSearchDoc } from "./searchQuery";
import type { LibraryComic } from "./types";

function makeComic(overrides: Partial<LibraryComic> = {}): LibraryComic {
  return {
    id: "local:a",
    name: "测试漫画",
    location: "测试漫画",
    author: "作者A",
    tags: ["热血", "奇幻"],
    localPath: "E:\\书架\\测试漫画",
    chapterCount: 10,
    imageCount: 200,
    readProgressPage: 0,
    scanStatus: "matched",
    favorited: false,
    readingDirection: "ltr",
    fitMode: "contain",
    readMode: "page",
    updatedAt: "2026-12-06T00:00:00Z",
    collectionIds: ["col-1"],
    ...overrides,
  };
}

describe("comicMerge reference preservation", () => {
  it("reuses identical LibraryComic references to keep searchQuery WeakMap intact", () => {
    const first = makeComic({ id: "local:1", name: "漫画一" });
    const second = makeComic({ id: "local:2", name: "漫画二" });
    const doc1Before = getPreparedSearchDoc(first);
    const doc2Before = getPreparedSearchDoc(second);

    const incoming = [
      makeComic({ id: "local:1", name: "漫画一" }),
      makeComic({ id: "local:2", name: "漫画二", chapterCount: 11 }),
    ];

    const merged = mergeComicsPreservingRefs([first, second], incoming);
    expect(merged[0]).toBe(first);
    expect(getPreparedSearchDoc(merged[0])).toBe(doc1Before);
    expect(merged[1]).not.toBe(second);
    expect(merged[1].chapterCount).toBe(11);
    expect(getPreparedSearchDoc(merged[1])).not.toBe(doc2Before);
  });

  it("returns the same array reference when every item snapshot is identical", () => {
    const list = [makeComic({ id: "local:1" }), makeComic({ id: "local:2" })];
    const cloned = [makeComic({ id: "local:1" }), makeComic({ id: "local:2" })];
    expect(isSameComicSnapshot(list[0], cloned[0])).toBe(true);
    expect(mergeComicsPreservingRefs(list, cloned)).toBe(list);
  });

  it("applies LibraryDelta upserts and deletions while keeping untouched references", () => {
    const keep = makeComic({ id: "local:keep", name: "保留" });
    const update = makeComic({ id: "local:update", name: "待更新", chapterCount: 3 });
    const remove = makeComic({ id: "local:remove", name: "待删除" });
    const added = makeComic({ id: "local:new", name: "新增漫画" });

    const next = applyLibraryDelta([keep, update, remove], {
      upserted: [
        makeComic({ id: "local:update", name: "待更新", chapterCount: 5 }),
        added,
      ],
      deletedIds: ["local:remove"],
      scanned: 2,
      updated: 2,
      missing: 1,
    });

    expect(next.map((c) => c.id)).toEqual(["local:new", "local:keep", "local:update"]);
    expect(next.find((c) => c.id === "local:keep")).toBe(keep);
    expect(next.find((c) => c.id === "local:update")?.chapterCount).toBe(5);
    expect(next.find((c) => c.id === "local:remove")).toBeUndefined();
  });
});
