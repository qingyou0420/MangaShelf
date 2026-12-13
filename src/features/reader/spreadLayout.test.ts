import { describe, expect, it } from "vitest";
import type { LocalChapter } from "../../lib/types";
import {
  alignSpreadIndex,
  computeLastSpreadStart,
  computeNextSpreadIndex,
  computeSpreadStarts,
  formatReaderPageLabel,
  getAdjacentChapter,
  isEffectiveCoverSolo,
  isSoloSpreadPage,
} from "./spreadLayout";

describe("spreadLayout pure helpers", () => {
  it("computes effective cover solo flag with spreadCover and spreadOffset", () => {
    expect(isEffectiveCoverSolo(true, false)).toBe(true);
    expect(isEffectiveCoverSolo(true, true)).toBe(false);
    expect(isEffectiveCoverSolo(false, false)).toBe(false);
    expect(isEffectiveCoverSolo(false, true)).toBe(true);
  });

  it("computes spread starts for standard cover-solo vs odd/even spreadOffset", () => {
    const emptyLandscape = new Set<number>();

    // Cover solo: [0], [1,2], [3,4], [5]
    expect(
      computeSpreadStarts({
        totalPages: 6,
        spreadCover: true,
        spreadOffset: false,
        landscapePages: emptyLandscape,
      }),
    ).toEqual([0, 1, 3, 5]);

    // Odd/even offset flips cover pairing: [0,1], [2,3], [4,5]
    expect(
      computeSpreadStarts({
        totalPages: 6,
        spreadCover: true,
        spreadOffset: true,
        landscapePages: emptyLandscape,
      }),
    ).toEqual([0, 2, 4]);
  });

  it("forces landscape pages and pages immediately preceding a landscape page to render solo", () => {
    const opts = {
      totalPages: 7,
      spreadCover: true,
      spreadOffset: false,
      landscapePages: new Set<number>([3]),
    };

    // 0 (cover solo), 1-2 (pair), 3 (landscape solo), 4-5 (pair), 6 (trailing solo)
    expect(isSoloSpreadPage(0, opts)).toBe(true);
    expect(isSoloSpreadPage(1, opts)).toBe(false);
    expect(isSoloSpreadPage(2, opts)).toBe(true); // index+1 is landscape
    expect(isSoloSpreadPage(3, opts)).toBe(true); // index itself is landscape
    expect(isSoloSpreadPage(4, opts)).toBe(false);
    expect(isSoloSpreadPage(6, opts)).toBe(true); // last page
    expect(computeSpreadStarts(opts)).toEqual([0, 1, 3, 4, 6]);

    // Landscape at index 2 makes index 1 solo too: [0], [1], [2], [3,4], [5,6]
    expect(
      computeSpreadStarts({
        totalPages: 7,
        spreadCover: true,
        spreadOffset: false,
        landscapePages: new Set<number>([2]),
      }),
    ).toEqual([0, 1, 2, 3, 5]);
  });

  it("navigates forward/backward cleanly and computes aligned/last spread starts", () => {
    const opts = {
      totalPages: 6,
      spreadCover: true,
      spreadOffset: false,
      landscapePages: new Set<number>([3]),
    };
    // Starts: [0], [1,2], [3], [4,5]
    expect(computeNextSpreadIndex(0, 1, "spread", opts)).toBe(1);
    expect(computeNextSpreadIndex(1, 1, "spread", opts)).toBe(3);
    expect(computeNextSpreadIndex(3, 1, "spread", opts)).toBe(4);
    expect(computeNextSpreadIndex(4, 1, "spread", opts)).toBe(6);

    // Backward steps land on exact previous spread start
    expect(computeNextSpreadIndex(4, -1, "spread", opts)).toBe(3);
    expect(computeNextSpreadIndex(3, -1, "spread", opts)).toBe(1);
    expect(computeNextSpreadIndex(1, -1, "spread", opts)).toBe(0);
    expect(computeNextSpreadIndex(0, -1, "spread", opts)).toBe(-1);

    // Non-spread mode steps by +-1
    expect(computeNextSpreadIndex(2, 1, "page", opts)).toBe(3);
    expect(computeNextSpreadIndex(2, -1, "page", opts)).toBe(1);

    // Last spread start lands on 4 (pair [4,5]) instead of misaligning on 5
    expect(computeLastSpreadStart("spread", opts)).toBe(4);
    expect(computeLastSpreadStart("page", opts)).toBe(5);
    expect(computeLastSpreadStart("spread", { ...opts, totalPages: 1 })).toBe(0);

    // Align right-hand member of a pair back to spread start
    expect(alignSpreadIndex(2, "spread", opts)).toBe(1);
    expect(alignSpreadIndex(5, "spread", opts)).toBe(4);
    expect(alignSpreadIndex(3, "spread", opts)).toBe(3);
    expect(alignSpreadIndex(2, "page", opts)).toBe(2);
  });

  it("formats page labels for empty, single, and paired spreads", () => {
    expect(formatReaderPageLabel(0, 0, "spread", false)).toBe("0 / 0");
    expect(formatReaderPageLabel(0, 10, "spread", false)).toBe("1 / 10");
    expect(formatReaderPageLabel(1, 10, "spread", true)).toBe("2-3 / 10");
    expect(formatReaderPageLabel(9, 10, "spread", true)).toBe("10 / 10");
    expect(formatReaderPageLabel(1, 10, "page", true)).toBe("2 / 10");
  });

  it("resolves adjacent chapters preferring the same specialKind", () => {
    const chapters: LocalChapter[] = [
      {
        id: "ch1",
        comicId: "c1",
        title: "第01话",
        path: "/1",
        pageCount: 10,
        readProgressPage: 0,
        specialKind: "regular",
      },
      {
        id: "vol1",
        comicId: "c1",
        title: "第01卷",
        path: "/v1",
        pageCount: 100,
        readProgressPage: 0,
        specialKind: "volume",
      },
      {
        id: "ch2",
        comicId: "c1",
        title: "第02话",
        path: "/2",
        pageCount: 10,
        readProgressPage: 0,
        specialKind: "regular",
      },
    ];
    expect(getAdjacentChapter(chapters, chapters[0], 1)?.id).toBe("ch2");
    expect(getAdjacentChapter(chapters, chapters[2], -1)?.id).toBe("ch1");
    expect(getAdjacentChapter(chapters, undefined, 1)).toBeUndefined();
  });
});
